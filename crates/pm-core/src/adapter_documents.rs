//! 어댑터 설정 문서 읽기와 훅 명령 판독 (Python `infra/adapter_documents.py`).
//!
//! 문서 형식은 경로의 확장자(소문자)가 정한다: `.toml` 은 TOML(`pytomllib`, Python `tomllib`), `.jsonc` 는 주석 가리기와 끝 쉼표
//! 지우기 뒤 JSON, 그 밖은 JSON(`pyjson::loads`). 글은 범용 줄바꿈(`\r\n`·`\r` → `\n`)으로 읽는다(Python `read_text`). UTF-8 이 아니거나
//! 풀리지 않거나 최상위가 객체가 아니면 오류다(Python 은 빈 문서로 읽는다, 다른 동작 D8). 훅 명령을 shlex 로 나누지 못하면 오류다
//! (Python 은 공백 나누기로 내려간다, D8).

use crate::adapter_specs::HOOK_COMMAND_ROOT_TOKENS;
use crate::shell_policy::{shlex_split, SplitError};
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{loads, JValue};
use pm_pycompat::pytomllib;
use std::fmt;
use std::path::Path;

/// 훅 항목이 명령을 싣는 키(POSIX·Windows).
const HOOK_COMMAND_KEYS: [&str; 2] = ["command", "commandWindows"];
/// 인터프리터를 앞세운 훅 명령의 첫 토큰(끝 이름 소문자, `.exe` 뗌).
const HOOK_COMMAND_INTERPRETERS: [&str; 10] = ["sh", "bash", "zsh", "dash", "python", "python3", "py", "node", "pwsh", "powershell"];
const EXE_SUFFIX: &str = ".exe";
const FORMAT_JSON: &str = "JSON";
const FORMAT_JSONC: &str = "JSONC";
const FORMAT_TOML: &str = "TOML";

/// 설정 문서를 풀지 못함.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterDocError {
    NotUtf8 { relpath: String, detail: String },
    /// `detail` 은 `{줄}번째 줄 {글자}번째 글자: {이유}` 또는 `문서 끝: {이유}`.
    Syntax { relpath: String, format: &'static str, detail: String },
    NotObject { relpath: String },
    HookCommand { relpath: String, event: String, detail: String },
}

impl fmt::Display for AdapterDocError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdapterDocError::NotUtf8 { relpath, detail } => write!(f, "어댑터 config 를 풀지 못했다: {relpath} (UTF-8 이 아님: {detail})"),
            AdapterDocError::Syntax { relpath, format, detail } => write!(f, "어댑터 config 를 풀지 못했다: {relpath} ({format} {detail})"),
            AdapterDocError::NotObject { relpath } => write!(f, "어댑터 config 를 풀지 못했다: {relpath} (최상위가 객체가 아님)"),
            AdapterDocError::HookCommand { relpath, event, detail } => {
                write!(f, "어댑터 config 를 풀지 못했다: {relpath} (hooks.{event} 훅 명령: {detail})")
            }
        }
    }
}

fn position_detail(at: Option<(usize, usize)>, reason: &str) -> String {
    match at {
        Some((line, column)) => format!("{line}번째 줄 {column}번째 글자: {reason}"),
        None => format!("문서 끝: {reason}"),
    }
}

/// Python JSON 오류 글 `{이유}: line {줄} column {글자} (char {n})` 을 나눈다(꼴이 다르면 글 그대로).
fn json_detail(message: &str) -> String {
    let Some((reason, rest)) = message.rsplit_once(": line ") else { return message.to_string() };
    let mut words = rest.split(' ');
    match (words.next().and_then(|line| line.parse().ok()), words.next(), words.next().and_then(|column| column.parse().ok())) {
        (Some(line), Some("column"), Some(column)) => position_detail(Some((line, column)), reason),
        _ => message.to_string(),
    }
}

fn universal_newlines(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_string()
    }
}

/// `_load_adapter_config_document(path)` — 설정 바이트 → 문서(최상위 객체). 실패는 오류다(Python 은 빈 문서).
pub fn parse_adapter_config(relpath: &str, bytes: &[u8]) -> Result<JValue, AdapterDocError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| AdapterDocError::NotUtf8 { relpath: relpath.to_string(), detail: format!("{}번째 바이트", error.valid_up_to()) })?;
    let text = universal_newlines(text);
    let suffix = Path::new(relpath).extension().map(|extension| extension.to_string_lossy().to_lowercase());
    let syntax = |format: &'static str, detail: String| AdapterDocError::Syntax { relpath: relpath.to_string(), format, detail };
    let document = match suffix.as_deref() {
        Some("toml") => pytomllib::loads(&text).map_err(|error| syntax(FORMAT_TOML, position_detail(error.at, &error.reason)))?,
        Some("jsonc") => {
            let cleaned = crate::jsonc::strip_jsonc_trailing_commas(&crate::jsonc::mask_jsonc_comments(&text));
            loads(&cleaned).map_err(|error| syntax(FORMAT_JSONC, json_detail(&error.message)))?
        }
        _ => loads(&text).map_err(|error| syntax(FORMAT_JSON, json_detail(&error.message)))?,
    };
    if !matches!(document, JValue::Obj(_)) {
        return Err(AdapterDocError::NotObject { relpath: relpath.to_string() });
    }
    Ok(document)
}

/// 항목 하나의 명령(POSIX·Windows 키, 빈 글·공백만은 뺀다).
fn entry_commands(entry: &JValue) -> Vec<String> {
    let texts = HOOK_COMMAND_KEYS.iter().filter_map(|key| entry.get(key).and_then(JValue::as_str));
    texts.filter(|command| !py_strip(command).is_empty()).map(str::to_string).collect()
}

/// 그 그룹이 실행하는 명령.
fn group_commands(group: &JValue) -> Vec<String> {
    let Some(JValue::Arr(entries)) = group.get("hooks") else { return Vec::new() };
    entries.iter().flat_map(entry_commands).collect()
}

/// agy 의 훅 파일 `{"<훅 이름>": {"<이벤트>": [항목…]}}` 의 명령. 도구 이벤트의 항목은 `matcher` 와 `hooks`, 그 밖의 항목은 `command` 를 갖는다.
/// `"enabled": false` 인 훅은 돌지 않으므로 없는 것이다.
fn agy_event_commands(document: &JValue) -> Vec<(String, Vec<(JValue, String)>)> {
    let mut out: Vec<(String, Vec<(JValue, String)>)> = Vec::new();
    let JValue::Obj(hooks) = document else { return out };
    for (_, hook) in hooks.iter().filter(|(_, hook)| hook.get("enabled") != Some(&JValue::Bool(false))) {
        let JValue::Obj(events) = hook else { continue };
        for (event, items) in events {
            let JValue::Arr(items) = items else { continue };
            let commands = items.iter().flat_map(|item| {
                let matcher = item.get("matcher").cloned().unwrap_or(JValue::Null);
                let found = if item.get("hooks").is_some() { group_commands(item) } else { entry_commands(item) };
                found.into_iter().map(move |command| (matcher.clone(), command))
            });
            match out.iter_mut().find(|(name, _)| name == event) {
                Some(slot) => slot.1.extend(commands),
                None => out.push((event.clone(), commands.collect())),
            }
        }
    }
    out
}

/// 훅 설정 파일 `relpath` 의 문서에서 이벤트(문서 차례)마다 [(그룹 matcher 값 또는 Null, 명령)]. 꼴이 어긋난 항목은 건너뛴다. agy 의 파일만 꼴이 다르다.
pub fn hook_event_commands(relpath: &str, document: &JValue) -> Vec<(String, Vec<(JValue, String)>)> {
    if relpath == crate::agy_hook_rules::AGY_HOOKS_RELPATH {
        return agy_event_commands(document);
    }
    let Some(JValue::Obj(events)) = document.get("hooks") else { return Vec::new() };
    let mut out: Vec<(String, Vec<(JValue, String)>)> = Vec::new();
    for (event, groups) in events {
        let mut commands = Vec::new();
        if let JValue::Arr(groups) = groups {
            for group in groups.iter().filter(|group| matches!(group, JValue::Obj(_))) {
                if !matches!(group.get("hooks"), Some(JValue::Arr(_))) {
                    continue;
                }
                let matcher = group.get("matcher").cloned().unwrap_or(JValue::Null);
                commands.extend(group_commands(group).into_iter().map(|command| (matcher.clone(), command)));
            }
        }
        match out.iter_mut().find(|(name, _)| name == event) {
            Some(slot) => slot.1 = commands,
            None => out.push((event.clone(), commands)),
        }
    }
    out
}

/// 훅 명령 → 토큰(POSIX shlex). 따옴표가 닫히지 않거나 끝이 `\` 면 오류다(Python 은 공백 나누기, D8).
pub fn split_hook_command(command: &str) -> Result<Vec<String>, SplitError> {
    shlex_split(command)
}

/// `_hook_script_relpath(token)` — 뿌리 앞붙임을 떼고, 빈 글·절대·`$` 포함·`..` 시작이면 None.
fn hook_script_relpath(token: &str) -> Option<String> {
    let text = py_strip(token).replace('\\', "/");
    let text = HOOK_COMMAND_ROOT_TOKENS.iter().find_map(|prefix| text.strip_prefix(prefix)).unwrap_or(&text).to_string();
    if text.is_empty() || text.starts_with('/') || text.contains('$') || text.starts_with("..") {
        return None;
    }
    Some(text)
}

/// `_hook_script_and_arguments(tokens)` — (스크립트 경로, 그 뒤 인자). 인터프리터가 앞서면 옵션을 건너뛴 첫 토큰이 스크립트다.
pub fn hook_script_and_arguments(tokens: &[String]) -> (Option<String>, Vec<String>) {
    let Some(first) = tokens.first() else { return (None, Vec::new()) };
    let normalized = py_strip(first).replace('\\', "/");
    let mut head = normalized.rsplit('/').next().unwrap_or_default().to_lowercase();
    if head.ends_with(EXE_SUFFIX) {
        head.truncate(head.len() - EXE_SUFFIX.len());
    }
    if !HOOK_COMMAND_INTERPRETERS.contains(&head.as_str()) {
        return (hook_script_relpath(first), tokens[1..].to_vec());
    }
    match tokens.iter().enumerate().skip(1).find(|(_, token)| !token.starts_with('-')) {
        Some((index, token)) => (hook_script_relpath(token), tokens[index + 1..].to_vec()),
        None => (None, Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// `test_trailing_comma_jsonc_reads_as_a_document`, `test_broken_jsonc_is_still_the_declared_empty_document`(바꿔 옮김: 오류, D8),
    /// 문서 읽기의 오류 갈래(깨진 JSON·JSONC·TOML, 최상위 배열, UTF-8 아님), 훅 명령 나누기·스크립트 경로·이벤트별 명령.
    #[test]
    fn documents_and_hook_commands() {
        let jsonc = parse_adapter_config(".opencode/opencode.jsonc", b"{\n  // c\n  \"a\": [1, 2,],\n}\n").unwrap();
        assert_eq!(jsonc, loads(r#"{"a": [1, 2]}"#).unwrap());
        assert_eq!(parse_adapter_config("x.TOML", b"a = 1\r\n").unwrap(), loads(r#"{"a": 1}"#).unwrap());
        assert_eq!(
            parse_adapter_config(".opencode/opencode.jsonc", b"{\n  \"a\": \n}").unwrap_err().to_string(),
            "어댑터 config 를 풀지 못했다: .opencode/opencode.jsonc (JSONC 3번째 줄 1번째 글자: Expecting value)"
        );
        assert_eq!(
            parse_adapter_config(".codex/config.toml", b"a = [1,\n").unwrap_err().to_string(),
            "어댑터 config 를 풀지 못했다: .codex/config.toml (TOML 문서 끝: Invalid value)"
        );
        assert_eq!(
            parse_adapter_config(".claude/settings.json", b"[1]").unwrap_err(),
            AdapterDocError::NotObject { relpath: ".claude/settings.json".into() }
        );
        assert!(matches!(parse_adapter_config(".claude/settings.json", &[0xff]), Err(AdapterDocError::NotUtf8 { .. })));
        assert_eq!(split_hook_command("bash 'a b"), Err(SplitError::NoClosingQuotation));
        assert_eq!(split_hook_command("a \\"), Err(SplitError::NoEscapedCharacter));
        assert_eq!(
            hook_script_and_arguments(&strings(&["/usr/bin/BASH.exe", "-x", "${CLAUDE_PROJECT_DIR}/.claude/a.sh", "--f", "1"])),
            (Some(".claude/a.sh".into()), strings(&["--f", "1"]))
        );
        assert_eq!(hook_script_and_arguments(&strings(&["./x.sh", "y"])), (Some("x.sh".into()), strings(&["y"])));
        assert_eq!(hook_script_and_arguments(&strings(&["py", "-3"])), (None, Vec::new()));
        assert_eq!(hook_script_and_arguments(&strings(&["$HOME/x.sh"])), (None, Vec::new()));
        assert_eq!(hook_script_and_arguments(&strings(&["../x.sh"])), (None, Vec::new()));
        let events = hook_event_commands("x.json", &loads(r#"{"hooks": {"A": "x", "B": [{"hooks": [{"command": " "}, {"commandWindows": "w"}]}, 3]}}"#).unwrap());
        assert_eq!(events, vec![("A".to_string(), Vec::new()), ("B".to_string(), vec![(JValue::Null, "w".to_string())])]);
    }

    /// agy 의 훅 파일 — 두 항목 꼴, 훅 이름 여럿의 같은 이벤트, 꺼진 훅, 꼴이 어긋난 항목.
    #[test]
    fn agy_hook_events() {
        use crate::agy_hook_rules::AGY_HOOKS_RELPATH;
        let document = loads(
            r#"{"pm": {"enabled": true, "PreInvocation": [{"type": "command", "command": "a"}], "PreToolUse": [{"matcher": "", "hooks": [{"command": "b"}, 1]}]},
                "off": {"enabled": false, "PreToolUse": [{"command": "x"}]},
                "mine": {"PreToolUse": [{"command": "c"}, 7, {"hooks": 3}, {"command": " "}], "Stop": "x"}, "bad": 3, "hooks": []}"#,
        )
        .unwrap();
        let text = |text: &str| JValue::Str(text.into());
        assert_eq!(
            hook_event_commands(AGY_HOOKS_RELPATH, &document),
            [
                ("PreInvocation".to_string(), vec![(JValue::Null, "a".to_string())]),
                ("PreToolUse".to_string(), vec![(text(""), "b".to_string()), (JValue::Null, "c".to_string())]),
            ]
        );
        assert!(hook_event_commands(AGY_HOOKS_RELPATH, &JValue::Arr(Vec::new())).is_empty());
        // 다른 하네스의 설정은 `hooks` 키만 읽는다.
        let claude = loads(r#"{"permissions": {"deny": [{"command": "x"}]}, "hooks": {"Stop": [{"hooks": [{"command": "a"}]}]}}"#).unwrap();
        assert_eq!(hook_event_commands(".claude/settings.json", &claude), [("Stop".to_string(), vec![(JValue::Null, "a".to_string())])]);
    }
}
