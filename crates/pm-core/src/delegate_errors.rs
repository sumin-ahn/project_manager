//! 위임 명령의 실패 꼴 (Python `domain/delegate_errors.py` 의 `DelegateError`).
//!
//! 설정 해소·검증·경로 봉쇄·라운드 예산 판정이 함께 쓰는 오류다. Python 진입점은 `오류: {exc}` 로 찍고 종료 1 이다.
//! 이름이 다른 하위 예외(`TerminalFixCollectError` 등)는 처음 던지는 티켓이 비공개 갈래 필드로 더한다.

use crate::exit::EngineError;
use std::fmt;

/// `DelegateError` — 표시 글은 Python `str(exc)` 그대로다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegateError {
    message: String,
}

impl DelegateError {
    pub const TYPE_NAME: &'static str = "DelegateError";

    pub fn new(message: impl Into<String>) -> Self {
        DelegateError { message: message.into() }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for DelegateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DelegateError {}

impl From<DelegateError> for EngineError {
    fn from(error: DelegateError) -> Self {
        EngineError::new(DelegateError::TYPE_NAME, error.message)
    }
}

/// `ReviewerTargetError` — 추가 리뷰어 대상 해소 거절. 표시 글은 Python `str(exc)` 그대로다(R4-01 이 넘긴 정의).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewerTargetError {
    message: String,
}

impl ReviewerTargetError {
    pub const TYPE_NAME: &'static str = "ReviewerTargetError";

    pub fn new(message: impl Into<String>) -> Self {
        ReviewerTargetError { message: message.into() }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ReviewerTargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ReviewerTargetError {}

impl From<ReviewerTargetError> for EngineError {
    fn from(error: ReviewerTargetError) -> Self {
        EngineError::new(ReviewerTargetError::TYPE_NAME, error.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_is_message_and_engine_kind_is_type_name() {
        let error = DelegateError::new("묶음 기록이 없습니다: C-x");
        assert_eq!(error.to_string(), "묶음 기록이 없습니다: C-x");
        assert_eq!(error.message(), "묶음 기록이 없습니다: C-x");
        let engine: EngineError = error.into();
        assert_eq!(engine.kind, "DelegateError");
        assert_eq!(engine.detail, "묶음 기록이 없습니다: C-x");
        assert!(engine.causes.is_empty());
    }

    #[test]
    fn reviewer_target_error_display_and_engine_kind() {
        let error = ReviewerTargetError::new("추가 리뷰어 대상이 없습니다");
        assert_eq!(error.to_string(), "추가 리뷰어 대상이 없습니다");
        assert_eq!(error.message(), "추가 리뷰어 대상이 없습니다");
        let engine: EngineError = error.into();
        assert_eq!((engine.kind.as_str(), engine.detail.as_str()), ("ReviewerTargetError", "추가 리뷰어 대상이 없습니다"));
    }
}
