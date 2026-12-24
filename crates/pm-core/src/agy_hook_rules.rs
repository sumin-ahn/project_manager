//! agy 훅 진입의 규칙 — 입력에서 판정에 쓰는 칸 고르기와 응답 꼴(ADR-0116).
//!
//! 판정은 다른 하네스와 같은 함수가 한다. agy 는 훅이 실패하면 도구를 그대로 실행하므로, 판정을 얻지 못한 답도 여기 꼴의 거부로 낸다.
//! `PreInvocation` 의 답에 모르는 맨 위 칸이 있으면 agy 가 답을 통째로 버린다.

use crate::hook_rules::model_text_field;
use pm_pycompat::pyjson::JValue;

/// 훅 설정 파일(홈 뿌리 기준).
pub const AGY_HOOKS_RELPATH: &str = ".agents/hooks.json";
pub const AGY_PRE_TOOL: &str = "pre-tool";
pub const AGY_PRE_INVOCATION: &str = "pre-invocation";
/// 턴이 끝날 때. 한 번 더 이을지 답한다.
pub const AGY_STOP: &str = "stop";
pub const AGY_STATUSLINE: &str = "statusline";
/// `pm hook agy <이름>` 의 이름. 채택자의 훅 파일과 사용자의 상태줄 설정이 부르므로 판 사이에 바꾸지 않는다.
pub const AGY_HOOK_NAMES: [&str; 4] = [AGY_PRE_TOOL, AGY_PRE_INVOCATION, AGY_STOP, AGY_STATUSLINE];
/// 사용자의 agy 설정 파일. `pm` 은 읽지도 쓰지도 않고 글에서 자리만 알린다.
const AGY_SETTINGS_SHOWN: &str = "~/.gemini/antigravity-cli/settings.json";
/// 사용자가 agy 설정 파일의 맨 위 객체에 넣는 줄.
pub const AGY_STATUSLINE_SETUP: &str = r#""statusLine": {"type": "command", "command": "pm hook agy statusline"}"#;
/// 모델이 스스로 끝낸 턴의 까닭.
const ENDED_BY_MODEL: &str = "NO_TOOL_CALL";
/// 사용자가 압축을 시키는 입력. 이때도 `PreInvocation` 이 돈다.
const COMPACT_COMMAND: &str = "/compact";
/// 찬 정도가 이만큼 내려가면 압축으로 본다(%p).
pub const COMPACTION_DROP_PCT: i64 = 5;
/// 거부 글에 보이는 명령의 글자 수.
const SHOWN_COMMAND_CHARS: usize = 200;

fn text<'a>(payload: &'a JValue, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(JValue::as_str).filter(|value| !value.is_empty())
}

fn object(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn string(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

/// 훅 입력의 공통 칸.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgyCall<'a> {
    pub conversation: &'a str,
    /// 주 대화. 서브에이전트에서는 `conversation` 과 다르다.
    pub root: &'a str,
    pub model: Option<&'a str>,
}

impl AgyCall<'_> {
    pub fn is_main(&self) -> bool {
        self.conversation == self.root
    }
}

pub fn agy_call(payload: &JValue) -> Result<AgyCall<'_>, String> {
    let number = |key: &str| text(payload, key).ok_or_else(|| format!("훅 입력에 {key} 가 없다(agy 1.5.30 이상이 필요하다)"));
    Ok(AgyCall { conversation: number("conversationId")?, root: number("rootConversationId")?, model: text(payload, "modelName") })
}

/// 도구 호출 하나 — 셸 명령이면 그 글, 그 밖은 이름과 인자.
#[derive(Clone, Debug, PartialEq)]
pub enum AgyTool<'a> {
    Shell(&'a str),
    Other { name: &'a str, input: JValue },
}

pub fn agy_tool(payload: &JValue) -> Result<AgyTool<'_>, String> {
    let call = payload.get("toolCall").ok_or("훅 입력에 toolCall 이 없다")?;
    let name = text(call, "name").ok_or("toolCall.name 이 글이 아니다")?;
    let input = match call.get("args") {
        None | Some(JValue::Null) => JValue::Obj(Vec::new()),
        Some(args @ JValue::Obj(_)) => args.clone(),
        Some(_) => return Err(format!("{} 의 인자가 객체가 아니다", model_text_field(name))),
    };
    if name != "run_command" {
        return Ok(AgyTool::Other { name, input });
    }
    let command = call.get("args").and_then(|args| args.get("CommandLine")).and_then(JValue::as_str);
    command.map(AgyTool::Shell).ok_or_else(|| "run_command 의 CommandLine 이 글이 아니다".to_string())
}

/// 이 호출이 가리키는 글 — 셸이면 명령, `path_key` 가 있으면 그 칸, 그 밖은 인자에 든 글 모두를 줄마다 하나씩 이은 것이다. 읽는 도구의 이름과
/// 인자 이름을 다 알 수 없어 모르는 도구는 모두 본다.
pub fn named_text(tool: &AgyTool, path_key: Option<&str>) -> String {
    fn collect<'v>(value: &'v JValue, found: &mut Vec<&'v str>) {
        match value {
            JValue::Str(text) => found.push(text),
            JValue::Arr(items) => items.iter().for_each(|item| collect(item, found)),
            JValue::Obj(pairs) => pairs.iter().for_each(|(_, item)| collect(item, found)),
            _ => {}
        }
    }
    match (tool, path_key) {
        (AgyTool::Shell(command), _) => command.to_string(),
        (AgyTool::Other { input, .. }, Some(key)) => input.get(key).and_then(JValue::as_str).unwrap_or_default().to_string(),
        (AgyTool::Other { input, .. }, None) => {
            let mut found = Vec::new();
            collect(input, &mut found);
            found.join("\n")
        }
    }
}

/// 턴이 끝날 때의 입력.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgyEnd {
    /// 한 번 더 이을 수 있는가. 앞선 이음이 없고 모델이 스스로 끝낸 턴이다.
    pub can_continue: bool,
    /// 뒤에 둔 명령이나 서브에이전트가 남았는가.
    pub work_left: bool,
}

/// 칸이 없거나 다른 꼴이면 둘 다 거짓이다. 뜻을 모르는 턴을 잇지 않는다.
pub fn agy_end(payload: &JValue) -> AgyEnd {
    let is_false = |key: &str| payload.get(key) == Some(&JValue::Bool(false));
    AgyEnd { can_continue: is_false("continuationActive") && text(payload, "terminationReason") == Some(ENDED_BY_MODEL), work_left: is_false("fullyIdle") }
}

/// 모델 호출 바로 앞의 입력.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgyTurn<'a> {
    /// 이 턴의 몇 번째 모델 호출인가(0부터).
    pub invocation: i128,
    pub user_input: &'a str,
}

impl AgyTurn<'_> {
    /// 턴의 첫 모델 호출인가.
    pub fn is_first(&self) -> bool {
        self.invocation == 0
    }

    /// `/compact` 가 부른 압축의 모델 호출인가. 넣은 글이 답할 대화에 닿지 않는다.
    pub fn is_compaction(&self) -> bool {
        self.is_first() && self.user_input.split_whitespace().next() == Some(COMPACT_COMMAND)
    }
}

pub fn agy_turn(payload: &JValue) -> Result<AgyTurn<'_>, String> {
    let invocation = payload.get("invocationNum").and_then(JValue::as_int).ok_or("invocationNum 이 정수가 아니다")?;
    Ok(AgyTurn { invocation, user_input: text(payload, "lastUserInput").unwrap_or_default() })
}

/// 상태줄 입력의 찬 정도 — 반올림해 100 에서 자른다. 첫 답 앞, 1 보다 작은 값, 수가 아닌 값은 None.
pub fn agy_used_pct(payload: &JValue) -> Option<i64> {
    let window = payload.get("context_window")?;
    window.get("current_usage").filter(|usage| **usage != JValue::Null)?;
    let used = match window.get("used_percentage")? {
        JValue::Int(value) => *value as f64,
        JValue::Float(value) => *value,
        _ => return None,
    };
    let rounded = used.round().clamp(0.0, 100.0);
    (rounded >= 1.0).then_some(rounded as i64)
}

pub fn looks_compacted(before: Option<i64>, now: Option<i64>) -> bool {
    matches!((before, now), (Some(before), Some(now)) if before - now >= COMPACTION_DROP_PCT)
}

// ── 응답 ─────────────────────────────────────────────────────────────────

/// 허용. 빈 객체는 1.5.30 앞 판이 거부로 읽는다.
pub fn agy_allow() -> JValue {
    object(vec![("decision", string("allow"))])
}

pub fn agy_deny(reason: &str) -> JValue {
    object(vec![("decision", string("deny")), ("reason", string(reason))])
}

/// 모델에 넣을 글. 없으면 빈 객체다.
pub fn agy_say(texts: &[String]) -> JValue {
    if texts.is_empty() {
        return JValue::Obj(Vec::new());
    }
    let message = object(vec![("systemMessage", JValue::Str(texts.join("\n\n")))]);
    object(vec![("injectSteps", JValue::Arr(vec![object(vec![("systemMessage", message)])]))])
}

/// 끝나려는 턴을 이 글로 잇는다.
pub fn agy_continue(reason: &str) -> JValue {
    object(vec![("decision", string("continue")), ("reason", string(reason))])
}

/// 사용자에게 글을 보이고 턴을 멈춘다.
pub fn agy_stop(message: &str) -> JValue {
    let error = object(vec![("userMessage", string(message))]);
    object(vec![("injectSteps", JValue::Arr(vec![object(vec![("errorMessage", error)])])), ("terminationBehavior", string("terminate"))])
}

// ── 글 ───────────────────────────────────────────────────────────────────

pub fn deletion_refusal(command: &str) -> String {
    let shown: String = model_text_field(command).chars().take(SHOWN_COMMAND_CHARS).collect();
    format!(
        "셸로 파일을 지우지 않는다: `{shown}`. 슬롯의 파일은 `pm session remove <경로>`, .project_manager/.local/tmp 아래는 `pm clean-tmp <경로>` 로 \
         지운다. 그 밖의 파일은 지울 까닭과 복사해 붙일 명령 한 줄을 사용자에게 보이고 멈춘다. 다른 명령으로 같은 일을 하지 않는다"
    )
}

/// `pm` 이 띄운 세션이 뒤에 일을 남기고 끝내려 할 때 턴을 잇는 글.
pub const WORK_LEFT_TEXT: &str =
    "뒤에서 도는 명령이나 서브에이전트가 있다. 결과가 필요하면 끝나기를 기다리고, 아니면 그것을 끝낸다. 그 뒤에 턴을 끝낸다";
/// 사용자가 연 세션이 메시지를 기다리지 않고 끝내려 할 때 턴을 잇는 글.
pub const NOT_WAITING_TEXT: &str = "메시지를 기다리는 명령이 돌고 있지 않다. `pm session inbox --wait` 를 기다리지 않고 뒤에서 띄운다(데몬으로 띄우지 \
     않는다). 그 뒤에 턴을 끝낸다";

/// 모델에 넣을 글을 만들지 못한 까닭.
pub fn say_failure_text(detail: &str) -> String {
    format!("[pm-hook] 이 대화에 넣을 글을 만들지 못했다({detail}). 도구 호출의 검사는 그대로 한다")
}

/// 찬 정도를 모르는 대화에 한 번 넣는 안내.
pub fn statusline_missing_text() -> String {
    format!(
        "[ctx-budget] 이 대화가 찬 정도를 모른다. 사용자에게 agy 설정 파일 `{AGY_SETTINGS_SHOWN}` 의 맨 위 객체에 `{AGY_STATUSLINE_SETUP}` 을 \
         직접 넣으라고 전한다. 그러면 압축이 가까울 때의 안내와 압축 뒤의 맡은 일이 저절로 들어온다. 세션이 그 파일을 대신 고치지 않는다"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::{dumps_ascii, loads, JsonLayout};

    fn line(value: &JValue) -> String {
        dumps_ascii(value, JsonLayout::Compact)
    }

    #[test]
    fn calls_need_both_conversations_and_readable_tools() {
        let payload = |text: &str| loads(text).unwrap();
        let sub = payload(r#"{"conversationId": "a", "rootConversationId": "b", "modelName": ""}"#);
        let call = agy_call(&sub).unwrap();
        assert_eq!((call.conversation, call.root, call.model, call.is_main()), ("a", "b", None, false));
        assert!(agy_call(&payload(r#"{"conversationId": "a", "rootConversationId": "a", "modelName": "m"}"#)).unwrap().is_main());
        for (text, missing) in [
            ("{}", "conversationId"),
            (r#"{"conversationId": "a"}"#, "rootConversationId"),
            (r#"{"conversationId": "", "rootConversationId": "a"}"#, "conversationId"),
            (r#"{"conversationId": "a", "rootConversationId": 3}"#, "rootConversationId"),
        ] {
            assert!(agy_call(&payload(text)).unwrap_err().contains(missing), "{text}");
        }

        let tool = |call: &str| payload(&format!(r#"{{"toolCall": {call}}}"#));
        assert_eq!(agy_tool(&tool(r#"{"name": "run_command", "args": {"CommandLine": ""}}"#)), Ok(AgyTool::Shell("")));
        let empty = || JValue::Obj(Vec::new());
        for args in ["", r#", "args": null"#, r#", "args": {}"#] {
            assert_eq!(agy_tool(&tool(&format!(r#"{{"name": "x"{args}}}"#))), Ok(AgyTool::Other { name: "x", input: empty() }), "{args}");
        }
        for bad in ["3", "{}", r#"{"name": ""}"#, r#"{"name": 1}"#, r#"{"name": "x", "args": []}"#, r#"{"name": "run_command"}"#, r#"{"name": "run_command", "args": {"CommandLine": 1}}"#] {
            assert!(agy_tool(&tool(bad)).is_err(), "{bad}");
        }
        assert!(agy_tool(&empty()).is_err());

        let turn = |text: &str| agy_turn(&payload(text)).map(|turn| (turn.is_first(), turn.is_compaction()));
        assert_eq!(turn(r#"{"invocationNum": 0, "lastUserInput": "/compact"}"#), Ok((true, true)));
        assert_eq!(turn(r#"{"invocationNum": 0, "lastUserInput": " /compact 표는 남긴다"}"#), Ok((true, true)));
        assert_eq!(turn(r#"{"invocationNum": 1, "lastUserInput": "/compact"}"#), Ok((false, false)));
        for text in ["/compactor", "compact", "이제 /compact", ""] {
            assert_eq!(turn(&format!(r#"{{"invocationNum": 0, "lastUserInput": "{text}"}}"#)), Ok((true, false)), "{text}");
        }
        assert_eq!(turn(r#"{"invocationNum": 0}"#), Ok((true, false)));
        assert!(turn("{}").is_err() && turn(r#"{"invocationNum": "0"}"#).is_err());
    }

    /// 이을 수 있는 것은 스스로 끝낸 첫 끝뿐이다. 앞은 실제 agy 의 입력이다.
    #[test]
    fn only_a_first_plain_end_can_continue() {
        let sample = include_str!("../../pm-cli/tests/fixtures/agy_hooks/Stop.json");
        let end = |text: &str| {
            let end = agy_end(&loads(text).unwrap());
            (end.can_continue, end.work_left)
        };
        assert_eq!(end(sample), (true, false));
        assert_eq!(end(&sample.replace("\"fullyIdle\": true", "\"fullyIdle\": false")), (true, true));
        for (from, to) in [("\"continuationActive\": false", "\"continuationActive\": true"), ("\"continuationActive\": false", "\"continuationActive\": \"false\""), ("\"continuationActive\": false,", ""), ("NO_TOOL_CALL", "ERROR")] {
            assert!(sample.contains(from));
            assert_eq!(end(&sample.replace(from, to)), (false, false), "{to}");
        }
        assert_eq!(end("{}"), (false, false));
        assert_eq!(end(include_str!("../../pm-cli/tests/fixtures/agy_hooks/Stop-terminated-by-hook.json")).0, false);
    }

    #[test]
    fn named_text_reads_every_argument_of_an_unknown_tool() {
        let input = loads(r#"{"Path": "a", "n": 3, "Queries": [{"x": ["b"]}, null, "c"]}"#).unwrap();
        let tool = AgyTool::Other { name: "x", input };
        assert_eq!(named_text(&tool, None), "a\nb\nc");
        assert_eq!((named_text(&tool, Some("Path")), named_text(&tool, Some("n"))), ("a".to_string(), String::new()));
        assert_eq!(named_text(&AgyTool::Shell("cat a"), None), "cat a");
    }

    #[test]
    fn answers_have_the_exact_shape() {
        assert_eq!(line(&agy_continue("a")), r#"{"decision":"continue","reason":"a"}"#);
        assert_eq!(line(&agy_allow()), r#"{"decision":"allow"}"#);
        assert_eq!(line(&agy_deny("a")), r#"{"decision":"deny","reason":"a"}"#);
        assert_eq!(line(&agy_say(&[])), "{}");
        assert_eq!(line(&agy_say(&["a".into(), "b".into()])), r#"{"injectSteps":[{"systemMessage":{"systemMessage":"a\n\nb"}}]}"#);
        assert_eq!(line(&agy_stop("a")), r#"{"injectSteps":[{"errorMessage":{"userMessage":"a"}}],"terminationBehavior":"terminate"}"#);
        let shown = deletion_refusal(&format!("rm\n{}", "가".repeat(300)));
        assert!(shown.contains(&"가".repeat(190)) && !shown.contains(&"가".repeat(201)) && !shown.contains('\n'), "{shown}");
    }

    /// 사용자에게 넣으라는 줄은 agy 문서의 꼴 그대로인 JSON 이다.
    #[test]
    fn statusline_values_and_setup_line() {
        let setup = loads(&format!("{{{AGY_STATUSLINE_SETUP}}}")).unwrap();
        let command = setup.get("statusLine").and_then(|line| line.get("command")).and_then(JValue::as_str);
        assert_eq!(command, Some("pm hook agy statusline"));
        let used = |usage: &str, value: &str| agy_used_pct(&loads(&format!(r#"{{"context_window": {{"current_usage": {usage}, "used_percentage": {value}}}}}"#)).unwrap());
        for (value, expected) in [("44.4", Some(44)), ("99.6", Some(100)), ("140", Some(100)), ("1", Some(1)), ("0.4", None), ("0", None), ("-3", None), ("null", None), ("\"44\"", None)] {
            assert_eq!(used("{}", value), expected, "{value}");
        }
        assert_eq!(used("null", "44.4"), None, "첫 답 앞");
        assert_eq!(agy_used_pct(&JValue::Obj(Vec::new())), None);
        assert!(looks_compacted(Some(50), Some(45)) && !looks_compacted(Some(50), Some(46)) && !looks_compacted(Some(40), Some(50)));
        assert!(!looks_compacted(None, Some(1)) && !looks_compacted(Some(90), None));
    }
}
