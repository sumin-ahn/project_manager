//! 오류 갈래와 종료 코드.
//!
//! 갈래 여섯: 거절(`PmError::Reject`, `Exit::Rejected`), 인자 오류(`Exit::UsageError`), 명시적 비성공
//! (`Exit::Unsuccessful`), 추가 리뷰어 라운드 상한 거절(`Exit::RoundLimitExceeded`), Ctrl+C 로 멈춤(`Exit::Interrupted`), 엔진 오류
//! (`PmError::Engine`, 패닉). 종료 코드는 0·1·2·3·4·130 이다.

use std::fmt;

const ENGINE_ERROR_PREFIX: &str = "[엔진 오류]";

/// 명령이 할 말을 다 쓴 뒤의 종료.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Success,
    Rejected,
    UsageError,
    Unsuccessful,
    /// 추가 리뷰어 라운드 상한·세션 호출 예산 거절(호출 전). 출하 방법론과 스킬이 rc 4 를 읽는다.
    RoundLimitExceeded,
    /// Ctrl+C 깃발이 선 뒤의 끝(셸 관례 128 + SIGINT 2).
    Interrupted,
}

impl Exit {
    pub fn code(self) -> u8 {
        match self {
            Exit::Success => 0,
            Exit::Rejected => 1,
            Exit::UsageError => 2,
            Exit::Unsuccessful => 3,
            Exit::RoundLimitExceeded => 4,
            Exit::Interrupted => 130,
        }
    }
}

/// `?` 로 올라오는 끝. 둘 다 종료 코드 1 이다.
#[derive(Debug)]
pub enum PmError {
    /// 깊은 곳의 `sys.exit("[중단] …")` — 문구를 그대로 표준 오류에 쓴다.
    Reject(String),
    Engine(EngineError),
}

/// 처리하지 못한 실패. Python traceback 에 대응하는 것은 `kind` 가 Python 예외 이름이고 원인이 없다.
#[derive(Debug)]
pub struct EngineError {
    pub kind: String,
    pub detail: String,
    pub causes: Vec<String>,
}

impl EngineError {
    pub fn new(kind: impl Into<String>, detail: impl Into<String>) -> Self {
        EngineError { kind: kind.into(), detail: detail.into(), causes: Vec::new() }
    }

    pub fn caused_by(mut self, cause: impl fmt::Display) -> Self {
        self.causes.push(cause.to_string());
        self
    }

    /// `[엔진 오류] <kind>: <detail>` 과 원인마다 `  원인: <원인>`.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("{ENGINE_ERROR_PREFIX} {}: {}", self.kind, self.detail)];
        lines.extend(self.causes.iter().map(|cause| format!("  원인: {cause}")));
        lines
    }
}

impl From<EngineError> for PmError {
    fn from(error: EngineError) -> Self {
        PmError::Engine(error)
    }
}

/// `[엔진 오류] 패닉: <message> (<location>)`.
pub fn panic_line(message: &str, location: &str) -> String {
    format!("{ENGINE_ERROR_PREFIX} 패닉: {message} ({location})")
}

pub fn exit_code(result: &Result<Exit, PmError>) -> u8 {
    match result {
        Ok(exit) => exit.code(),
        Err(_) => Exit::Rejected.code(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_the_five_values() {
        let codes: Vec<u8> = [Exit::Success, Exit::Rejected, Exit::UsageError, Exit::Unsuccessful, Exit::Interrupted]
            .iter()
            .map(|e| e.code())
            .collect();
        assert_eq!(codes, [0, 1, 2, 3, 130]);
        assert_eq!(exit_code(&Ok(Exit::Unsuccessful)), 3);
        assert_eq!(exit_code(&Err(PmError::Reject("[중단] x".into()))), 1);
        assert_eq!(exit_code(&Err(EngineError::new("KeyError", "'id'").into())), 1);
    }

    /// R4-11 — 라운드 상한 거절은 4, Ctrl+C 는 130.
    #[test]
    fn codes_cover_round_limit_and_interrupt() {
        assert_eq!(Exit::RoundLimitExceeded.code(), 4);
        assert_eq!(exit_code(&Ok(Exit::RoundLimitExceeded)), 4);
        assert_eq!(Exit::Interrupted.code(), 130);
    }

    #[test]
    fn interrupted_exit_code_is_130() {
        assert_eq!(Exit::Interrupted.code(), 130);
        assert_eq!(exit_code(&Ok(Exit::Interrupted)), 130);
    }

    #[test]
    fn engine_error_lines_and_causes() {
        assert_eq!(EngineError::new("KeyError", "'id'").lines(), ["[엔진 오류] KeyError: 'id'"]);
        let chained = EngineError::new("출력", "표준 출력에 쓰지 못했다").caused_by("디스크 가득 참").caused_by("둘째");
        assert_eq!(
            chained.lines(),
            ["[엔진 오류] 출력: 표준 출력에 쓰지 못했다", "  원인: 디스크 가득 참", "  원인: 둘째"]
        );
    }

    #[test]
    fn panic_line_shape() {
        assert_eq!(panic_line("시험 패닉", "src/a.rs:1:2"), "[엔진 오류] 패닉: 시험 패닉 (src/a.rs:1:2)");
    }
}
