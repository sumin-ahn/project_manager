//! `pm` 이 띄우는 agy 의 설정, 인자, 입력, 결과 읽기 (ADR-0116). 창 없는 실행의 꼴이다.
//!
//! 표준 출력은 한 줄에 사건 하나인 JSON 이다. 실패는 종료 코드만으로 알 수 없다. 허용되지 않은 동작은 턴 전체를 취소하고도 종료 0 과
//! `SUCCESS` 를 낸다.

use crate::hook_rules::model_text_field;
use crate::platform::Os;
use crate::shell_read::ShellName;
use crate::shell_removal::deletion_names;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};

/// agy 가 자동 압축을 시작하는 토큰 수를 정하는 환경 변수.
pub const AGY_COMPACT_ENV: &str = "AGY_CLI_AUTO_COMPACT_OVERRIDE";
/// `pm` 이 띄우는 세션의 압축 한도이자 찬 정도의 분모. 창 없는 출력에는 한도가 없다.
pub const AGY_COMPACT_TOKENS: i64 = 200_000;
/// 사용자가 연 대화에 글을 넣은 답의 칸.
const SENT: &str = "sendMessage";
/// 답에 섞인 접속 열쇠를 가린 글.
const HIDDEN_KEY: &str = "(열쇠)";
const SUCCESS: &str = "SUCCESS";
/// 표준 오류에서 실패의 까닭이 JSON 으로 오는 줄의 머리.
const ERROR_LINE: &str = "AGY_ERROR:";
/// 허용 규칙을 더하라고 권하는 줄의 머리. `pm` 의 설정과 맞지 않아 옮기지 않는다.
const ADVICE_LINE: &str = "jetski:";
const ERROR_TEXT_CHARS: usize = 200;
/// 까닭이나 표준 오류의 한 줄에 함께 든 낱말들(소문자)과 할 일. 처음 맞는 것을 쓴다.
const NEXT_STEPS: [(&[&[&str]], &str); 4] = [
    (
        &[&["authentication required"], &["unauthenticated"], &["not logged in"], &["please sign in"]],
        "사용자가 터미널에서 `agy` 를 한 번 열어 로그인한 뒤 메시지를 보낸다",
    ),
    (
        &[&["invalid model selection"]],
        "쓸 수 있는 이름은 `pm config delegate models --harness agy --json` 이 보인다. 이 세션은 띄울 때의 모델을 계속 쓰므로 설정을 고친 뒤 거두고 \
         다시 맡긴다",
    ),
    (&[&["conversation \"", "\" not found"]], "agy 에 이 대화가 남아 있지 않아 메시지로는 이어지지 않는다. 거두고 다시 맡긴다"),
    (&[&["resource_exhausted"], &["quota"]], "agy 의 사용 한도에 걸렸다. 풀린 뒤 메시지를 보내면 같은 대화로 이어진다"),
];
const AFTER_DENIAL: &str = "그 동작 없이 하라고 메시지를 보내면 같은 대화로 이어진다";

fn object(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn string(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

/// 지우는 명령을 막는 권한 규칙. 훅이 돌지 못한 때의 둘째 막음이다. Windows 의 규칙은 명령 글 전체와 맞아야 하므로 정규식
/// 하나다. 나누는 글자에 줄바꿈을 넣지 않아, 여러 줄 글의 둘째 줄이 지우는 낱말로 시작해도 막지 않는다.
pub fn deletion_rules(os: Os) -> Vec<String> {
    match os {
        Os::Windows => {
            let names = deletion_names(ShellName::PowerShell).join("|");
            vec![format!(r"command(regex:(?i)\s*(.*[;&|{{(]\s*|cmd(\.exe)?\s+/c\s+)?({names})(\.exe)?(\s(?s:.*))?)")]
        }
        Os::Other => deletion_names(ShellName::Bash).iter().map(|name| format!("command({name})")).collect(),
    }
}

/// `--settings` 파일의 글. `home` 은 링크를 푼 홈 경로다. 묻지 않고 실행하게 하고, 막는 일은 `pm` 의 훅과 지우기 규칙이 한다.
pub fn settings_text(os: Os, home: &str) -> String {
    let trusted = match os {
        Os::Windows => vec![home.replace('\\', "/"), home.replace('/', "\\")],
        Os::Other => vec![home.to_string()],
    };
    let list = |items: Vec<String>| JValue::Arr(items.into_iter().map(JValue::Str).collect());
    let settings = object(vec![
        ("agentMode", string("")),
        ("toolPermission", string("always-proceed")),
        ("trustedWorkspaces", list(trusted)),
        ("permissions", object(vec![("deny", list(deletion_rules(os)))])),
    ]);
    format!("{}\n", dumps(&settings, JsonLayout::OneLine))
}

/// 턴 하나의 인자. 글은 표준 입력이다.
pub fn turn_argv(settings: &str, model: Option<&str>, conversation: Option<&str>) -> Vec<String> {
    let mut argv = vec!["agy", "--input-format", "stream-json", "--output-format", "stream-json", "--settings", settings];
    argv.extend(model.into_iter().flat_map(|model| ["--model", model]));
    argv.extend(conversation.into_iter().flat_map(|conversation| ["--conversation", conversation]));
    argv.into_iter().map(str::to_string).collect()
}

/// 표준 입력의 한 줄.
pub fn turn_input(text: &str) -> String {
    let event = object(vec![("event", string("user")), ("message", object(vec![("content", string(text))]))]);
    format!("{}\n", dumps(&event, JsonLayout::OneLine))
}

/// 뒤에서부터 본 사건 가운데 이름이 `name` 인 것의 몸통. JSON 이 아닌 줄은 건너뛴다.
fn events_from_end<'o>(stdout: &'o str, name: &'static str) -> impl Iterator<Item = JValue> + 'o {
    stdout.lines().rev().filter_map(|line| loads(line).ok()).filter_map(move |event| {
        (event.get("event").and_then(JValue::as_str) == Some(name)).then(|| event.get(name).cloned())?
    })
}

fn result(stdout: &str) -> Option<JValue> {
    events_from_end(stdout, "result").next()
}

fn denied_names(result: &JValue) -> Vec<&str> {
    let Some(JValue::Arr(denied)) = result.get("denied_actions") else { return Vec::new() };
    let text = |action: &'static str| move |denied| JValue::get(denied, action).and_then(JValue::as_str).filter(|name| !name.is_empty());
    denied.iter().map(|action| text("display_name")(action).or_else(|| text("action")(action)).unwrap_or("이름 없음")).collect()
}

/// 비지 않은 첫 줄(200자까지).
fn first_text_line<'t>(mut lines: impl Iterator<Item = &'t str>) -> Option<String> {
    let line = lines.find(|line| !line.trim().is_empty())?;
    Some(model_text_field(line).chars().take(ERROR_TEXT_CHARS).collect())
}

/// 표준 오류의 `AGY_ERROR` 줄이 말하는 짧은 까닭.
fn short_error(stderr: &str) -> Option<String> {
    let line = stderr.lines().rev().find_map(|line| line.trim().strip_prefix(ERROR_LINE))?;
    first_text_line(loads(line.trim()).ok()?.get("short_error")?.as_str()?.lines())
}

/// 턴이 실패했으면 까닭과 할 일. 종료 0 이어도 결과가 없거나, 상태가 다르거나, 거부된 동작이 있으면 실패다.
pub fn turn_failure(code: i32, stdout: &str, stderr: &str) -> Option<String> {
    let result = result(stdout);
    let status = result.as_ref().and_then(|result| result.get("status")).and_then(JValue::as_str);
    let denied = result.as_ref().map(denied_names).unwrap_or_default();
    if code == 0 && status == Some(SUCCESS) && denied.is_empty() {
        return None;
    }
    let told = || result.as_ref()?.get("error").and_then(JValue::as_str).and_then(|error| first_text_line(error.lines()));
    let last_line = || first_text_line(stderr.lines().rev().filter(|line| !line.trim().starts_with(ADVICE_LINE)));
    let reason = if denied.is_empty() {
        told().or_else(|| short_error(stderr)).or_else(last_line).unwrap_or_else(|| match (&result, status) {
            (None, _) => "결과 없이 끝났다".to_string(),
            (Some(_), status) => format!("상태 {}", model_text_field(status.unwrap_or("모름"))),
        })
    } else {
        let names: String = model_text_field(&denied.join(", ")).chars().take(ERROR_TEXT_CHARS).collect();
        format!("허용하지 않은 동작이라 턴이 취소됐다: {names}")
    };
    let searched = format!("{reason}\n{stderr}").to_lowercase();
    let on_one_line = |words: &[&str]| searched.lines().any(|line| words.iter().all(|word| line.contains(word)));
    let found = NEXT_STEPS.iter().find(|(phrases, _)| phrases.iter().any(|words| on_one_line(words))).map(|(_, step)| *step);
    let step = if denied.is_empty() { found } else { Some(AFTER_DENIAL) };
    let ended = (code != 0).then(|| format!("종료 {code}"));
    let parts: Vec<&str> = ended.as_deref().into_iter().chain([reason.trim_end_matches('.')]).chain(step).collect();
    Some(parts.join(". "))
}

/// 그 대화의 마지막 모델 호출이 쓴 토큰의 비율(1~100). 없거나 1 보다 작거나 수가 아니면 None 이다. 압축에 쓴 양, 서브에이전트의 대화, 결과
/// 사건의 누계는 보지 않는다.
pub fn turn_used_pct(stdout: &str, conversation: &str) -> Option<i64> {
    let step = events_from_end(stdout, "step_update").find(|step| {
        let is = |key: &str, wanted: &str| step.get(key).and_then(JValue::as_str) == Some(wanted);
        is("step_type", "agent_response") && is("conversation_id", conversation) && matches!(step.get("usage"), Some(JValue::Obj(_)))
    })?;
    let tokens = |key: &str| step.get("usage")?.get(key)?.as_int().filter(|tokens| *tokens >= 0);
    let limit = i128::from(AGY_COMPACT_TOKENS);
    let used = tokens("input_tokens")?.checked_add(tokens("cache_read_tokens")?)?.checked_mul(100)?.checked_add(limit / 2)? / limit;
    i64::try_from(used.min(100)).ok().filter(|used| *used >= 1)
}

/// 성공한 턴의 답(비면 None). 채우기가 쓴다.
pub fn turn_reply(stdout: &str) -> Option<String> {
    if turn_failure(0, stdout, "").is_some() {
        return None;
    }
    result(stdout)?.get("response").and_then(JValue::as_str).filter(|reply| !reply.trim().is_empty()).map(str::to_string)
}

// ── 사용자가 연 대화에 글 넣기 ────────────────────────────────────────────

/// 사용자가 연 대화에 글 하나를 넣는 명령. 사용자의 글로 넣는 `--as-user` 는 쓰지 않는다.
pub fn send_argv(program: &str, conversation: &str, line: &str) -> Vec<String> {
    [program, "agentapi", "send-message", conversation, line].map(str::to_string).to_vec()
}

/// 글 전체와 줄마다에서 읽은 JSON.
fn answers(output: &str) -> impl Iterator<Item = JValue> + '_ {
    std::iter::once(output).chain(output.lines()).filter_map(|text| loads(text.trim()).ok())
}

fn told_error(answer: &JValue) -> Option<&str> {
    answer.get("error").and_then(JValue::as_str).filter(|error| !error.trim().is_empty())
}

/// 글을 받았다는 답인가. 표준 출력이 `response.sendMessage` 가 있고 오류가 없는 JSON 이면 참이다.
pub fn message_sent(stdout: &str) -> bool {
    let sent = |answer: &JValue| answer.get("response").and_then(|response| response.get(SENT)).is_some_and(|sent| *sent != JValue::Null);
    answers(stdout).any(|answer| sent(&answer) && told_error(&answer).is_none())
}

/// 받지 않은 까닭 한 줄(200자까지). `output` 은 두 출력을 이은 글이다. `key` 는 `(열쇠)` 로 가린 뒤에 자른다.
pub fn send_error(output: &str, key: &str) -> String {
    let hidden = |text: &str| if key.is_empty() { text.to_string() } else { text.replace(key, HIDDEN_KEY) };
    let output = hidden(output);
    // JSON 이 다르게 적은 글자는 읽은 뒤에야 열쇠와 같아진다.
    let told = answers(&output).find_map(|answer| first_text_line(hidden(told_error(&answer)?).lines()));
    let reason = told.or_else(|| first_text_line(output.lines().rev())).unwrap_or_else(|| "까닭을 말하지 않았다".into());
    reason.trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::Regex;

    const WINDOWS_RULE: &str = r"command(regex:(?i)\s*(.*[;&|{(]\s*|cmd(\.exe)?\s+/c\s+)?(rm|rmdir|unlink|shred|remove-item|ri|rd|del|erase)(\.exe)?(\s(?s:.*))?)";

    /// 두 OS 의 설정, 인자, 입력이 실제 agy 로 확인한 글 그대로다.
    #[test]
    fn settings_arguments_and_input_have_the_exact_shape() {
        assert_eq!(
            settings_text(Os::Other, "/h"),
            "{\"agentMode\": \"\", \"toolPermission\": \"always-proceed\", \"trustedWorkspaces\": [\"/h\"], \"permissions\": {\"deny\": \
             [\"command(rm)\", \"command(rmdir)\", \"command(unlink)\", \"command(shred)\"]}}\n"
        );
        assert_eq!(deletion_rules(Os::Windows), [WINDOWS_RULE]);
        for home in [r"D:\h", "D:/h"] {
            let settings = loads(&settings_text(Os::Windows, home)).unwrap();
            let trusted = ["D:/h", r"D:\h"].map(|path| JValue::Str(path.into())).to_vec();
            assert_eq!(settings.get("trustedWorkspaces"), Some(&JValue::Arr(trusted)));
            assert_eq!(settings.get("permissions").unwrap().get("deny"), Some(&JValue::Arr(vec![JValue::Str(WINDOWS_RULE.into())])));
        }
        let head = "agy --input-format stream-json --output-format stream-json --settings /s.json";
        assert_eq!(turn_argv("/s.json", None, None).join(" "), head);
        assert_eq!(turn_argv("/s.json", Some("m"), Some("c1")).join(" "), format!("{head} --model m --conversation c1"));
        let input = turn_input("[pm 메시지 2] \"가\"\n나");
        assert_eq!(input, "{\"event\": \"user\", \"message\": {\"content\": \"[pm 메시지 2] \\\"가\\\"\\n나\"}}\n");
    }

    /// Windows 의 규칙은 명령 글 전체와 견준다.
    #[test]
    fn the_windows_rule_blocks_deletions_only() {
        let rule = deletion_rules(Os::Windows).remove(0);
        let pattern = rule.strip_prefix("command(regex:").and_then(|rule| rule.strip_suffix(')')).unwrap();
        let rule = Regex::new(&format!("^(?:{pattern})$")).unwrap();
        for blocked in ["Remove-Item x", "remove-item -Recurse x", "cmd /c del x", "echo hi; rm x", "if ($a) { ri x }", "rd.exe x", "a && erase x", "gci | ri", "Remove-Item x\nWrite-Output hi", "Remove-Item x\r\nWrite-Output hi", "  Remove-Item x", "if ($x) {\n  Remove-Item x\n}"] {
            assert!(rule.is_match(blocked), "{blocked}");
        }
        for passed in ["pm session remove x", "Write-Output delete-me-not", "git rm x", "echo rm", "rmx y", "pm --home D:/h session submit", "pm session send pm '첫 줄\ndel 키를 더했다'", "git commit -m '첫 줄\n\nerase 를 뺐다'", "Get-Content x\nWrite-Output rm"] {
            assert!(!rule.is_match(passed), "{passed}");
        }
    }

    /// 사용자가 연 대화에 넣는 명령, 받았다는 답, 까닭. 실패의 글은 실제 agy 1.6.7 의 것이다.
    #[test]
    fn a_line_for_an_open_conversation_is_sent_and_judged() {
        assert_eq!(send_argv("/b/agy", "c1", "글 `x`"), ["/b/agy", "agentapi", "send-message", "c1", "글 `x`"]);
        for sent in [r#"{"response": {"sendMessage": {"recipientId": "c1"}}}"#, "{\n  \"response\": {\"sendMessage\": {}}\n}\n", "앞줄\n{\"response\": {\"sendMessage\": {}}, \"error\": \"\"}\r\n"] {
            assert!(message_sent(sent), "{sent}");
        }
        for unsent in ["", "ok", "[]", "{}", r#"{"response": {}}"#, r#"{"response": {"sendMessage": null}}"#, r#"{"response": {"sendMessage": {}}, "error": "x"}"#, r#"{"sendMessage": {}}"#, r#"{"response": "sendMessage"}"#] {
            assert!(!message_sent(unsent), "{unsent}");
        }
        let refused = r#"{"response": {}, "error": "rpc error: code = Unauthenticated desc = unauthenticated: invalid CSRF token"}"#;
        assert_eq!(send_error(refused, "k-1"), "rpc error: code = Unauthenticated desc = unauthenticated: invalid CSRF token");
        assert_eq!(send_error("경고\n{\"error\": \"\\n첫 줄.\\n둘째\"}\n끝", "k-1"), "첫 줄");
        assert_eq!(send_error("앞\n끝 줄\n\n", ""), "끝 줄");
        assert_eq!(send_error(" \n", "k-1"), "까닭을 말하지 않았다");
        // 열쇠는 어느 자리에 어떻게 적혀 있어도 가리고, 가린 뒤에 자른다.
        for output in ["token k-1 refused", r#"{"error": "token k-1 refused"}"#, r#"{"error": "token k\u002d1 refused"}"#] {
            assert_eq!(send_error(output, "k-1"), "token (열쇠) refused", "{output}");
        }
        let cut = send_error(&format!("{}secret-key", "가".repeat(197)), "secret-key");
        assert_eq!(cut, format!("{}(열쇠", "가".repeat(197)));
    }

    fn ended(fields: &str) -> String {
        format!("{{\"event\":\"init\"}}\n깨진 줄\n{{\"event\":\"result\",\"result\":{{{fields}}}}}\n{{\"event\":\"later\"}}\n")
    }

    #[test]
    fn failures_carry_a_reason_and_a_next_step() {
        let success = ended(r#""status":"SUCCESS","response":"답""#);
        assert_eq!(turn_failure(0, &success, "error: 옛 경고"), None);
        assert_eq!(turn_failure(0, &ended(r#""status":"SUCCESS","response":"""#), ""), None, "답이 빈 것만으로는 실패가 아니다");
        assert_eq!(turn_failure(0, &success.replace('\n', "\r\n"), ""), None);
        assert_eq!(turn_failure(3, &success, "앞\n끝 줄.\n\n").as_deref(), Some("종료 3. 끝 줄"));

        let denied = ended(r#""status":"SUCCESS","response":"","denied_actions":[{"action":"custom","display_name":"Subagent"},{"action":"mcp"},3]"#);
        let advice = "jetski: Add an allow-rule under permissions.allow in settings.json";
        assert_eq!(
            turn_failure(0, &denied, advice).as_deref(),
            Some("허용하지 않은 동작이라 턴이 취소됐다: Subagent, mcp, 이름 없음. 그 동작 없이 하라고 메시지를 보내면 같은 대화로 이어진다")
        );

        let model = ended(r#""status":"ERROR","error":"\ninvalid model selection (--model \"flash\")\nAvailable models:\n  A""#);
        let text = turn_failure(1, &model, "error: 다른 글").unwrap();
        assert!(text.starts_with("종료 1. invalid model selection (--model \"flash\"). 쓸 수 있는 이름은 `pm config delegate models") && !text.contains("Available"), "{text}");
        let gone = ended(r#""status":"ERROR","error":"conversation \"a9100000-0001-4000-8000-000000000001\" not found""#);
        assert_eq!(
            turn_failure(1, &gone, "").as_deref(),
            Some("종료 1. conversation \"a9100000-0001-4000-8000-000000000001\" not found. agy 에 이 대화가 남아 있지 않아 메시지로는 이어지지 않는다. 거두고 다시 맡긴다")
        );
        assert_eq!(turn_failure(1, "", "conversation \"c1\" 를 연다\nfile \"x\" not found").as_deref(), Some("종료 1. file \"x\" not found"));
        let short = r#"error: x
AGY_ERROR: {"short_error":"You are out of Quota.","status":"RESOURCE_EXHAUSTED"}
끝"#;
        assert_eq!(turn_failure(3, "", short).as_deref(), Some("종료 3. You are out of Quota. agy 의 사용 한도에 걸렸다. 풀린 뒤 메시지를 보내면 같은 대화로 이어진다"));
        let login = turn_failure(1, "", "error: Authentication required\njetski: allow it").unwrap();
        assert!(login.starts_with("종료 1. error: Authentication required. 사용자가 터미널에서 `agy`") && !login.contains("jetski"), "{login}");
        assert_eq!(turn_failure(0, "{\"event\":\"init\"}\n", advice).as_deref(), Some("결과 없이 끝났다"));
        assert_eq!(turn_failure(0, &ended(r#""status":"CANCELED""#), "").as_deref(), Some("상태 CANCELED"));
        assert_eq!(turn_failure(0, "{\"event\":\"result\",\"result\":[]}", "").as_deref(), Some("상태 모름"));
        let long = turn_failure(1, "", &"가".repeat(500)).unwrap();
        assert_eq!(long, format!("종료 1. {}", "가".repeat(200)));

        assert_eq!(turn_reply(&success).as_deref(), Some("답"));
        for without in [denied.as_str(), "", &ended(r#""status":"SUCCESS","response":" \n""#), &ended(r#""status":"ERROR","response":"답""#)] {
            assert_eq!(turn_reply(without), None, "{without}");
        }
    }

    #[test]
    fn used_share_reads_the_last_model_call_of_the_conversation() {
        let step = |conversation: &str, kind: &str, usage: &str| {
            format!("{{\"event\":\"step_update\",\"step_update\":{{\"conversation_id\":\"{conversation}\",\"step_type\":\"{kind}\",\"usage\":{usage}}}}}\n")
        };
        let tokens = |input: &str, cached: &str| format!("{{\"input_tokens\":{input},\"cache_read_tokens\":{cached}}}");
        let first = step("a", "agent_response", &tokens("20000", "60000"));
        let used = |more: &str| turn_used_pct(&format!("{first}{more}"), "a");
        assert_eq!(used(""), Some(40));
        assert_eq!(used(&step("a", "agent_response", &tokens("2369", "7092"))), Some(5), "반올림");
        for later in [
            step("b", "agent_response", &tokens("190000", "0")),
            step("a", "checkpoint", &tokens("116", "0")),
            step("a", "agent_response", "null"),
            ended(r#""conversation_id":"a","usage":{"input_tokens":900000,"cache_read_tokens":0}"#),
        ] {
            assert_eq!(used(&later), Some(40), "{later}");
        }
        for unknown in [tokens("\"5000\"", "0"), tokens("-1", "9000"), tokens("1.5", "0"), "{}".into(), tokens("0", "0"), tokens(&i128::MAX.to_string(), "1"), tokens(&i128::MAX.to_string(), "0")] {
            assert_eq!(used(&step("a", "agent_response", &unknown)), None, "{unknown}");
        }
        assert_eq!(used(&step("a", "agent_response", &tokens("900000", "5"))), Some(100));
        assert_eq!((turn_used_pct(&first, "b"), turn_used_pct("", "a")), (None, None));
    }
}
