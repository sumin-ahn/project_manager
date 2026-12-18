//! 창 확인 실행의 결과 (Python `smoke.run` 의 판정과 글). 창 안 화면이 창 표시로 부른 `list_projects` 응답 하나, 또는 시간 초과로
//! 결과가 정해진다. 결과보다 창 닫기가 먼저 오면 그것도 실패 결과다(Python 판도 결과 없이 창이 닫히면 1). 결과 줄은 모두 표준 출력
//! 한 줄이다.

use serde_json::Value;
use std::time::Duration;

/// 창이 뜨고 화면이 뒤쪽을 부르기를 기다리는 한도(신호가 오면 바로 끝나므로 붐빌 때에 맞춘다).
pub const SMOKE_TIMEOUT: Duration = Duration::from_secs(60);
const PASS_RC: i32 = 0;
const FAIL_RC: i32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmokeOutcome {
    Ok { projects: usize },
    BackendError { kind: String, message: String },
    /// 응답이 오류도 목록도 아닌 꼴이다(글은 그 응답).
    UnexpectedReply(String),
    TimedOut,
    /// 결과가 나오기 전에 창이 닫혔다(창 닫기 단추, 창 관리자의 닫기 요청).
    WindowClosed,
}

/// 창 손님의 `list_projects` 응답 하나를 결과로.
pub fn outcome_of(reply: &Value) -> SmokeOutcome {
    if let Some(error) = reply.get("error") {
        let text = |key: &str| error.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        return SmokeOutcome::BackendError { kind: text("kind"), message: text("message") };
    }
    match reply.get("projects").and_then(Value::as_array) {
        Some(projects) => SmokeOutcome::Ok { projects: projects.len() },
        None => SmokeOutcome::UnexpectedReply(reply.to_string()),
    }
}

/// 결과 한 줄과 종료 코드.
pub fn report(outcome: &SmokeOutcome) -> (String, i32) {
    match outcome {
        SmokeOutcome::Ok { projects } => (format!("smoke ok — 화면 로드 · 등록 프로젝트 {projects}개"), PASS_RC),
        SmokeOutcome::BackendError { kind, message } => (format!("[중단] 브리지가 오류를 냈다: {kind}: {message}"), FAIL_RC),
        SmokeOutcome::UnexpectedReply(reply) => (format!("[중단] 브리지가 목록도 오류도 아닌 응답을 냈다: {reply}"), FAIL_RC),
        SmokeOutcome::TimedOut => {
            (format!("[중단] {}초 안에 창의 화면이 뒤쪽을 부르지 않았다.", SMOKE_TIMEOUT.as_secs()), FAIL_RC)
        }
        SmokeOutcome::WindowClosed => ("[중단] 창 확인 결과가 나오기 전에 창이 닫혔다.".to_string(), FAIL_RC),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 통과만 0 이고 뒤쪽 오류·꼴이 다른 응답·시간 초과는 1 이다. 통과 줄 머리는 `smoke ok`.
    #[test]
    fn only_a_listed_reply_passes_the_smoke_run() {
        let listed = outcome_of(&json!({"projects": [{"path": "/a", "name": "a"}, {"path": "/b", "name": "b"}]}));
        assert_eq!(listed, SmokeOutcome::Ok { projects: 2 });
        assert_eq!(report(&listed), ("smoke ok — 화면 로드 · 등록 프로젝트 2개".to_string(), 0));
        assert_eq!(report(&outcome_of(&json!({"projects": []}))).1, 0);
        let failed = outcome_of(&json!({"error": {"kind": "invalid-path", "message": "등록부를 읽지 못했다", "stderr": "", "rc": null}}));
        assert_eq!(report(&failed), ("[중단] 브리지가 오류를 냈다: invalid-path: 등록부를 읽지 못했다".to_string(), 1));
        let odd = outcome_of(&json!({"projects": 3}));
        assert_eq!(report(&odd), (r#"[중단] 브리지가 목록도 오류도 아닌 응답을 냈다: {"projects":3}"#.to_string(), 1));
        assert_eq!(report(&SmokeOutcome::TimedOut), ("[중단] 60초 안에 창의 화면이 뒤쪽을 부르지 않았다.".to_string(), 1));
        assert!(report(&listed).0.starts_with("smoke ok"));
    }

    /// 결과보다 먼저 온 창 닫기는 통과(0)가 아니라 중단 줄과 1 이다.
    #[test]
    fn closing_the_window_before_the_result_fails_the_smoke_run() {
        assert_eq!(report(&SmokeOutcome::WindowClosed), ("[중단] 창 확인 결과가 나오기 전에 창이 닫혔다.".to_string(), 1));
    }
}
