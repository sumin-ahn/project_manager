//! 위임 채널 훅이 하네스에 돌려주는 응답 JSON (Python `domain/codex_envelope._codex_decision_envelope`,
//! `app/codex_hook._codex_observation_failure`, `app/delegate_channel.evaluate_hook` 의 응답 꼴).
//!
//! Codex 응답은 (답, 관측 실패) 두 값에서 `codex_envelope` 한 곳으로만 만든다. 꼴은 `{}`, 다섯 칸 거부,
//! `{"suppressOutput": true}` 와 그 셋에 관측 실패 경고가 붙은 셋, 모두 여섯이다. Python 판의 꼴 검사
//! (`_validated_codex_envelope` 와 키 집합 상수)는 옮기지 않는다(꼴이 틀린 응답이 생기지 않는다, C4). 쓰기(구분자 고르기)는
//! 부르는 쪽 몫이다: Codex PreToolUse 와 decide 는 `JsonLayout::Compact`, Claude 와 SubagentStart 는 `JsonLayout::OneLine`.

use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use pm_pycompat::pyjson::JValue;

const PRE_TOOL_USE: &str = "PreToolUse";
const DENY: &str = "deny";
const BLOCK: &str = "block";
/// 관측 실패 경고의 머리와 꼬리.
const WARNING_HEAD: &str = "[delegate-channel/warn] Codex 관측 기록 실패";
const WARNING_TAIL: &str = "차단 판정은 유지하고 matcher drift 관측은 불완전함";
/// 거부 사유와 경고를 잇는 글(Python `f"{reason}; {warning}".lstrip("; ")`).
const REASON_JOINER: &str = "; ";

/// Codex 훅의 답: PreToolUse 허용(`{}`), PreToolUse 거부(사유), SubagentStart 관측.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexAnswer {
    Allow,
    Deny(String),
    Observed,
}

/// 관측 기록의 OS 실패(Python 예외 이름과 글). 판정은 그대로 두고 응답 글로 보인다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservationFailure {
    pub kind: String,
    pub detail: String,
}

impl ObservationFailure {
    /// 응답에 붙는 경고 글. 실패 글은 줄마다 나눠 공백 하나로 잇고 다듬으며, 비면 예외 이름을 쓴다.
    pub fn warning(&self) -> String {
        let joined = py_splitlines(&self.detail, false).join(" ");
        let detail = match py_strip(&joined) {
            "" => self.kind.as_str(),
            text => text,
        };
        format!("{WARNING_HEAD}({}: {detail}); {WARNING_TAIL}", self.kind)
    }
}

fn text(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

fn object(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

/// 다섯 칸 거부(Codex 0.147.0 에서 잰 바이트). 사유 세 칸이 같다.
fn codex_deny(reason: &str) -> JValue {
    object(vec![
        ("decision", text(BLOCK)),
        ("reason", text(reason)),
        (
            "hookSpecificOutput",
            object(vec![
                ("hookEventName", text(PRE_TOOL_USE)),
                ("permissionDecision", text(DENY)),
                ("permissionDecisionReason", text(reason)),
            ]),
        ),
        ("systemMessage", text(reason)),
        ("suppressOutput", JValue::Bool(false)),
    ])
}

/// Codex 훅 응답 JSON. 관측 실패가 있으면 거부는 사유 세 칸에 `<사유>; <경고>`, 허용은 `{"systemMessage", "suppressOutput": false}`,
/// SubagentStart 는 `{"suppressOutput": false, "systemMessage"}`(Python dict 에 있던 키의 값만 바뀐 차례)다.
pub fn codex_envelope(answer: &CodexAnswer, failure: Option<&ObservationFailure>) -> JValue {
    let warning = failure.map(ObservationFailure::warning);
    match (answer, warning) {
        (CodexAnswer::Allow, None) => object(vec![]),
        (CodexAnswer::Allow, Some(warning)) => {
            object(vec![("systemMessage", JValue::Str(warning)), ("suppressOutput", JValue::Bool(false))])
        }
        (CodexAnswer::Deny(reason), None) => codex_deny(reason),
        (CodexAnswer::Deny(reason), Some(warning)) => {
            let combined = format!("{reason}{REASON_JOINER}{warning}");
            codex_deny(combined.trim_start_matches([';', ' ']))
        }
        (CodexAnswer::Observed, None) => object(vec![("suppressOutput", JValue::Bool(true))]),
        (CodexAnswer::Observed, Some(warning)) => {
            object(vec![("suppressOutput", JValue::Bool(false)), ("systemMessage", JValue::Str(warning))])
        }
    }
}

/// Claude PreToolUse 거부 응답.
pub fn claude_deny_envelope(reason: &str) -> JValue {
    object(vec![(
        "hookSpecificOutput",
        object(vec![
            ("hookEventName", text(PRE_TOOL_USE)),
            ("permissionDecision", text(DENY)),
            ("permissionDecisionReason", text(reason)),
        ]),
    )])
}

/// Claude PreToolUse 경고 응답(막지 않음, 카드 어긋남).
pub fn claude_warning_envelope(reason: &str) -> JValue {
    object(vec![("hookSpecificOutput", object(vec![("hookEventName", text(PRE_TOOL_USE)), ("additionalContext", text(reason))]))])
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::{dumps, JsonLayout};

    fn failure(kind: &str, detail: &str) -> ObservationFailure {
        ObservationFailure { kind: kind.into(), detail: detail.into() }
    }

    const WARN: &str = "[delegate-channel/warn] Codex 관측 기록 실패(FileExistsError: [Errno 17] File exists: '/h/d'); 차단 판정은 유지하고 matcher drift 관측은 불완전함";

    /// 관측 실패 없는 세 꼴의 바이트(Codex PreToolUse 는 Compact, SubagentStart 는 OneLine).
    #[test]
    fn quiet_codex_envelopes() {
        assert_eq!(dumps(&codex_envelope(&CodexAnswer::Allow, None), JsonLayout::Compact), "{}");
        assert_eq!(dumps(&codex_envelope(&CodexAnswer::Observed, None), JsonLayout::OneLine), r#"{"suppressOutput": true}"#);
        assert_eq!(
            dumps(&codex_envelope(&CodexAnswer::Deny("R 한".into()), None), JsonLayout::Compact),
            r#"{"decision":"block","reason":"R 한","hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"R 한"},"systemMessage":"R 한","suppressOutput":false}"#
        );
    }

    /// `test_codex_deny_observation_failure_preserves_exact_block_shape` 의 꼴 — 거부는 다섯 칸을 지키고 사유 세 칸이 `<사유>; <경고>`.
    #[test]
    fn deny_with_failure_keeps_five_fields() {
        let got = dumps(&codex_envelope(&CodexAnswer::Deny("R".into()), Some(&failure("FileExistsError", "[Errno 17] File exists: '/h/d'"))), JsonLayout::Compact);
        let combined = format!("R; {WARN}");
        assert_eq!(
            got,
            format!(
                r#"{{"decision":"block","reason":"{combined}","hookSpecificOutput":{{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"{combined}"}},"systemMessage":"{combined}","suppressOutput":false}}"#
            )
        );
    }

    /// 허용과 SubagentStart 의 경고 꼴 — 키 차례가 서로 반대다.
    #[test]
    fn allow_and_observed_with_failure() {
        let fail = failure("FileExistsError", "[Errno 17] File exists: '/h/d'");
        assert_eq!(
            dumps(&codex_envelope(&CodexAnswer::Allow, Some(&fail)), JsonLayout::Compact),
            format!(r#"{{"systemMessage":"{WARN}","suppressOutput":false}}"#)
        );
        assert_eq!(
            dumps(&codex_envelope(&CodexAnswer::Observed, Some(&fail)), JsonLayout::OneLine),
            format!(r#"{{"suppressOutput": false, "systemMessage": "{WARN}"}}"#)
        );
    }

    /// 경고 글: 여러 줄은 공백 하나로 잇고 다듬으며, 빈 글(공백·줄바꿈뿐 포함)은 예외 이름이다.
    #[test]
    fn warning_text_joins_lines_and_falls_back_to_kind() {
        assert_eq!(
            failure("OSError", " a\nb\r\nc ").warning(),
            "[delegate-channel/warn] Codex 관측 기록 실패(OSError: a b c); 차단 판정은 유지하고 matcher drift 관측은 불완전함"
        );
        for empty in ["", " \n "] {
            assert_eq!(
                failure("PermissionError", empty).warning(),
                "[delegate-channel/warn] Codex 관측 기록 실패(PermissionError: PermissionError); 차단 판정은 유지하고 matcher drift 관측은 불완전함"
            );
        }
    }

    /// 거부 사유가 비면 Python `lstrip("; ")` 처럼 앞의 `; ` 를 뗀다(그 밖의 사유는 그대로).
    #[test]
    fn empty_deny_reason_with_failure_drops_the_joiner() {
        let fail = failure("OSError", "x");
        let JValue::Obj(fields) = codex_envelope(&CodexAnswer::Deny(String::new()), Some(&fail)) else { panic!() };
        assert_eq!(fields[1].1, JValue::Str(fail.warning()));
        let JValue::Obj(fields) = codex_envelope(&CodexAnswer::Deny(" ;R".into()), Some(&fail)) else { panic!() };
        assert_eq!(fields[1].1, JValue::Str(format!("R; {}", fail.warning())));
    }

    /// Claude 거부·경고 응답(OneLine 바이트).
    #[test]
    fn claude_envelopes() {
        assert_eq!(
            dumps(&claude_deny_envelope("R"), JsonLayout::OneLine),
            r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "R"}}"#
        );
        assert_eq!(
            dumps(&claude_warning_envelope("W"), JsonLayout::OneLine),
            r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": "W"}}"#
        );
    }
}
