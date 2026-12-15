//! 뒤쪽 오류 한 건과 그 JSON 꼴(`{"error":{"kind","message","stderr","rc"}}`). 실패를 null·빈 값으로 바꾸지 않고 이 값으로
//! 화면에 원문(표준 오류, 종료 코드)까지 넘긴다.

use pm_manager_model::ErrorKind;
use serde_json::{json, Value};

/// 부르기 전에 거절한 요청의 종료 코드 칸 — 엔진을 부르지 않았다는 관리자 자신의 값이다(사용법 오류와 같은 2).
pub(crate) const REJECT_RC: i64 = 2;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Failure {
    pub kind: ErrorKind,
    pub message: String,
    pub stderr: String,
    pub rc: Option<i64>,
}

impl Failure {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Failure {
        Failure { kind, message: message.into(), stderr: String::new(), rc: None }
    }

    /// 부르기 전 거절 — 표준 오류 없음, 종료 코드 칸 2.
    pub fn refused(kind: ErrorKind, message: impl Into<String>) -> Failure {
        Failure { rc: Some(REJECT_RC), ..Failure::new(kind, message) }
    }

    pub fn with_output(mut self, stderr: impl Into<String>, rc: i64) -> Failure {
        self.stderr = stderr.into();
        self.rc = Some(rc);
        self
    }

    pub fn to_json(&self) -> Value {
        json!({"error": {"kind": self.kind.as_str(), "message": self.message, "stderr": self.stderr, "rc": self.rc}})
    }
}

/// 성공 값이나 오류 JSON.
pub(crate) fn reply(result: Result<Value, Failure>) -> Value {
    result.unwrap_or_else(|failure| failure.to_json())
}

/// 경로를 풀지 못했다(F14).
pub(crate) fn unresolvable(value: &str, reason: impl std::fmt::Display) -> Failure {
    Failure::new(ErrorKind::InvalidPath, format!("경로를 풀지 못했다: {value} ({reason})"))
}

/// OS 오류 글(Python `str(OSError)` 꼴, 경로 없이).
pub(crate) fn io_text(error: std::io::Error) -> String {
    pm_infra::fs::FsError::Io { error, path: None, path2: None }.to_string()
}

/// 표준 오류의 첫 비지 않은 줄(앞뒤 공백을 뗀 글). 없으면 None.
pub(crate) fn first_line(stderr: &str) -> Option<&str> {
    stderr.lines().map(str::trim).find(|line| !line.is_empty())
}

/// 엔진이 0 이 아닌 종료 코드로 끝났다(F25). 표준 오류 전부와 종료 코드를 싣는다.
pub(crate) fn engine_exit(rc: i32, stderr: &str) -> Failure {
    let message = match first_line(stderr) {
        Some(line) => format!("pm 이 종료 코드 {rc} 로 끝났다: {line}"),
        None => format!("pm 이 종료 코드 {rc} 로 끝났다"),
    };
    Failure::new(ErrorKind::Engine, message).with_output(stderr, i64::from(rc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_json_keeps_the_key_order_and_a_null_rc() {
        let text = Failure::new(ErrorKind::InvalidPath, "글").to_json().to_string();
        assert_eq!(text, r#"{"error":{"kind":"invalid-path","message":"글","stderr":"","rc":null}}"#);
        let refused = Failure::refused(ErrorKind::NotAllowed, "거절").to_json().to_string();
        assert_eq!(refused, r#"{"error":{"kind":"not-allowed","message":"거절","stderr":"","rc":2}}"#);
    }

    #[test]
    fn the_engine_exit_message_takes_the_first_non_blank_stderr_line() {
        let failure = engine_exit(2, "\n  \n  usage: pm --keys\nsecond\n");
        assert_eq!(failure.message, "pm 이 종료 코드 2 로 끝났다: usage: pm --keys");
        assert_eq!((failure.kind, failure.stderr.as_str(), failure.rc), (ErrorKind::Engine, "\n  \n  usage: pm --keys\nsecond\n", Some(2)));
        assert_eq!(engine_exit(1, "").message, "pm 이 종료 코드 1 로 끝났다");
        assert_eq!(engine_exit(-9, " \n").message, "pm 이 종료 코드 -9 로 끝났다");
    }
}
