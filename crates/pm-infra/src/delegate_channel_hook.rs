//! 위임 채널 훅의 판정 진입 (Python `app/delegate_channel.py` 의 `evaluate_hook`·`_evaluate_codex_decision`·`_decide_agent_input`,
//! `app/codex_hook.py` 의 두 관측, `cli/delegate_channel_guard.main` 의 네 모드 몸통).
//!
//! 판정 본체는 R4-10 `delegate_channel::decide` 하나이고 이 모듈은 훅 입력을 그 입력으로 바꾸고 응답 JSON 값을 돌려준다. 입력
//! 읽기·설정 읽기·카드 읽기·판정 입력 오류는 모두 엔진 오류이고(판정을 얻지 못하면 부르는 쪽이 막는다), 판정이 오류면 응답·관측
//! 줄·잠금 파일을 하나도 만들지 않는다. 예외는 관측 기록의 OS 실패 하나로, 판정을 그대로 두고 응답 글에 경고로 보인다. 설정과
//! 카드는 이름이 프레임워크 역할로 정규화된 뒤에만 읽고 SubagentStart 는 설정을 읽지 않는다. git 을 부르지 않고 출력을 쓰지 않는다
//! (명령과 쓰기는 R7-07).

use crate::clock::Clock;
use crate::codex_observation::append_codex_observation;
use crate::delegate_channel::decide;
use crate::env::Env;
use crate::fs::utf8_error_message;
use crate::harness::watchdog::HARNESS_SESSIONS;
use crate::stores::local_config;
use crate::user_home::pathlib_is_absolute;
use pm_core::codex_observation::ObservedEvent;
use pm_core::delegate_channel_rules::{
    materialize_cwd, normalize_agent_name, not_role_reason, ChannelDecision, ChannelRow, CODEX_ROLE_INPUT_FIELD,
};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::hook_envelope::{claude_deny_envelope, claude_warning_envelope, codex_envelope, CodexAnswer};
use pm_core::platform::Os;
use pm_core::reviewer_budget::python_type_name;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{loads, py_repr_value, JValue, JsonErrorKind};

const CLAUDE_HARNESS: &str = "claude";
const CODEX_HARNESS: &str = "codex";
const AGENT_TOOL: &str = "Agent";
const TOOL_NAME_KEY: &str = "tool_name";
const TOOL_INPUT_KEY: &str = "tool_input";
const SUBAGENT_TYPE_KEY: &str = "subagent_type";
const CWD_KEY: &str = "cwd";
const VERDICT_ALLOW: &str = "allow";
const VERDICT_DENY: &str = "deny";
const VALUE_ERROR: &str = "ValueError";
const TYPE_ERROR: &str = "TypeError";
/// 짝 없는 대리 코드가 든 입력의 오류 종류(R2-12 관측 줄 읽기와 같은 꼴, 다른 동작 D3).
const HOOK_INPUT_KIND: &str = "훅 입력";

/// 판정 진입 결과: 프레임워크 역할이 아닌 에이전트의 기록 행(설정을 읽지 않음)이나 R4-10 판정.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentDecision {
    NotRole { reason: String },
    Channel(ChannelDecision),
}

impl AgentDecision {
    /// 판정 글. 기록 행은 "allow".
    pub fn verdict(&self) -> &'static str {
        match self {
            AgentDecision::NotRole { .. } => VERDICT_ALLOW,
            AgentDecision::Channel(decision) => decision.verdict(),
        }
    }

    pub fn reason(&self) -> &str {
        match self {
            AgentDecision::NotRole { reason } => reason,
            AgentDecision::Channel(decision) => &decision.reason,
        }
    }

    /// decide 한 줄(`{"verdict", "reason", "harness", "model"}`). 기록 행의 하네스·모델은 빈 글.
    pub fn to_json(&self) -> JValue {
        let (harness, model) = match self {
            AgentDecision::NotRole { .. } => ("", ""),
            AgentDecision::Channel(decision) => (decision.harness.as_str(), decision.model.as_str()),
        };
        JValue::Obj(vec![
            ("verdict".into(), JValue::Str(self.verdict().into())),
            ("reason".into(), JValue::Str(self.reason().into())),
            ("harness".into(), JValue::Str(harness.into())),
            ("model".into(), JValue::Str(model.into())),
        ])
    }
}

/// 훅 표준 입력 바이트 전체를 JSON 객체로 읽는다. UTF-8 아님은 `UnicodeDecodeError`, JSON 아님은 `JSONDecodeError`(Python 글),
/// 겹침 상한 초과는 `RecursionError`, 짝 없는 대리 코드는 `훅 입력`, 객체가 아니면 `TypeError`.
pub fn read_hook_object(input: &[u8]) -> Result<JValue, EngineError> {
    let text = std::str::from_utf8(input).map_err(|error| EngineError::new("UnicodeDecodeError", utf8_error_message(input, &error)))?;
    let value = loads(text).map_err(|error| {
        let kind = match error.kind {
            JsonErrorKind::Invalid => "JSONDecodeError",
            JsonErrorKind::TooDeep => "RecursionError",
            JsonErrorKind::LoneSurrogate => HOOK_INPUT_KIND,
        };
        EngineError::new(kind, error.message)
    })?;
    match value {
        JValue::Obj(_) => Ok(value),
        _ => Err(EngineError::new(TYPE_ERROR, "hook input JSON must be an object")),
    }
}

/// 훅·decide 가 받은 cwd 가 이 OS 의 절대경로인가(Python `Path(value).is_absolute()`).
pub fn hook_cwd_is_absolute(value: &str) -> bool {
    pathlib_is_absolute(Os::CURRENT, value)
}

fn materialized(mut decision: AgentDecision, cwd: Option<&str>) -> AgentDecision {
    match &mut decision {
        AgentDecision::NotRole { reason } => *reason = materialize_cwd(Os::CURRENT, reason, cwd),
        AgentDecision::Channel(channel) => channel.reason = materialize_cwd(Os::CURRENT, &channel.reason, cwd),
    }
    decision
}

/// `_decide_agent_input` — 이름을 정규화하고, 역할이면 `local.conf` 를 읽어 R4-10 `decide` 를 부른 뒤 사유의 `<worktree>` 를 cwd 로
/// 채운다. 역할이 아니면 설정을 읽지 않고 기록 행이다(하네스가 셋 밖이면 `ValueError`). 명시 등급 오류는 `ValueError`.
pub fn decide_agent_input(
    home: &Home,
    agent_name: &str,
    self_harness: &str,
    tier: Option<&str>,
    cwd: Option<&str>,
    env: &Env,
) -> Result<AgentDecision, EngineError> {
    let decision = match normalize_agent_name(agent_name, self_harness, tier)? {
        None => {
            // R4-10 `decide` 와 같은 원천(세션 표지 표의 하네스 이름)으로 본다.
            let harness = py_strip(self_harness).to_lowercase();
            if !HARNESS_SESSIONS.iter().any(|(name, _)| *name == harness) {
                return Err(EngineError::new(
                    VALUE_ERROR,
                    format!("위임 채널 판정 입력의 하네스를 알 수 없다: {}", py_repr_str(self_harness)),
                ));
            }
            AgentDecision::NotRole { reason: not_role_reason(self_harness, agent_name) }
        }
        Some((role, tier)) => {
            let conf = local_config(home)?;
            AgentDecision::Channel(decide(&home.root, role, tier, &conf, self_harness, env)?)
        }
    };
    Ok(materialized(decision, cwd))
}

/// Claude PreToolUse 훅(`evaluate_hook`). `Agent` 도구의 프레임워크 역할만 판정하고, 거부는 거부 응답, 카드 경고는 경고 응답,
/// 그 밖은 응답 없음(`None`). `tool_input` 이 객체가 아니면 `TypeError`. 사유의 `<worktree>` 는 입력 `cwd` 가 글일 때 채운다.
pub fn claude_delegate_hook(home: &Home, payload: &JValue, env: &Env) -> Result<Option<JValue>, EngineError> {
    if payload.get(TOOL_NAME_KEY).and_then(JValue::as_str) != Some(AGENT_TOOL) {
        return Ok(None);
    }
    let tool_input = match payload.get(TOOL_INPUT_KEY) {
        Some(input @ JValue::Obj(_)) => input,
        other => {
            let type_name = other.map_or("NoneType", python_type_name);
            return Err(EngineError::new(TYPE_ERROR, format!("Claude PreToolUse 훅 입력 tool_input 이 JSON 객체가 아니다: {type_name}")));
        }
    };
    let Some(JValue::Str(agent_name)) = tool_input.get(SUBAGENT_TYPE_KEY) else { return Ok(None) };
    let Some((role, tier)) = normalize_agent_name(agent_name, CLAUDE_HARNESS, None)? else { return Ok(None) };
    let conf = local_config(home)?;
    let mut decision = decide(&home.root, role, tier, &conf, CLAUDE_HARNESS, env)?;
    let deny = decision.verdict() == VERDICT_DENY;
    if !deny && decision.row != ChannelRow::NativeCardWarning {
        return Ok(None);
    }
    decision.reason = materialize_cwd(Os::CURRENT, &decision.reason, payload.get(CWD_KEY).and_then(JValue::as_str));
    Ok(Some(if deny { claude_deny_envelope(&decision.reason) } else { claude_warning_envelope(&decision.reason) }))
}

/// Codex PreToolUse spawn 훅(`_evaluate_codex_decision` + 관측). `cwd` 가 이 OS 의 절대경로가 아니면 판정보다 먼저 `ValueError` 이고
/// 아무것도 쓰지 않는다. 역할 이름은 `tool_input.agent_type`(글이 아니면 빈 글). 판정 뒤 관측 줄을 쓰고, 그 OS 실패는 응답에 경고로
/// 붙인다. 응답은 거부면 다섯 칸, 허용이면 `{}`.
pub fn codex_pretooluse(home: &Home, payload: &JValue, env: &Env, clock: &dyn Clock) -> Result<JValue, EngineError> {
    let cwd = match payload.get(CWD_KEY) {
        Some(JValue::Str(cwd)) if hook_cwd_is_absolute(py_strip(cwd)) => py_strip(cwd),
        other => {
            let shown = other.map_or_else(|| "None".to_string(), py_repr_value);
            return Err(EngineError::new(VALUE_ERROR, format!("Codex PreToolUse 훅 입력 cwd 가 절대경로가 아니다: {shown}")));
        }
    };
    let agent_name = match payload.get(TOOL_INPUT_KEY).and_then(|input| input.get(CODEX_ROLE_INPUT_FIELD)) {
        Some(JValue::Str(name)) => name.as_str(),
        _ => "",
    };
    let decision = decide_agent_input(home, agent_name, CODEX_HARNESS, None, Some(cwd), env)?;
    let event = ObservedEvent::PreToolUse { verdict: decision.verdict(), reason: decision.reason() };
    let failure = append_codex_observation(home, payload, &event, clock).err();
    let answer = if decision.verdict() == VERDICT_DENY { CodexAnswer::Deny(decision.reason().to_string()) } else { CodexAnswer::Allow };
    Ok(codex_envelope(&answer, failure.as_ref()))
}

/// Codex SubagentStart 관측 훅(`observe_codex_subagent_start`). 설정을 읽지 않고 관측 줄만 쓴다. 응답은 `{"suppressOutput": true}`,
/// 관측 OS 실패면 경고가 붙은 꼴.
pub fn codex_subagent_start(home: &Home, payload: &JValue, clock: &dyn Clock) -> JValue {
    let failure = append_codex_observation(home, payload, &ObservedEvent::SubagentStart, clock).err();
    codex_envelope(&CodexAnswer::Observed, failure.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{FixedUtcClock, UtcInstant};
    use crate::codex_observation::{observation_dir, scan_codex_observation_misses};
    use crate::native_agent_card::CLAUDE_NATIVE_AGENT_CARDS;
    use crate::tempdir::TempDir;
    use pm_core::delegate_channel_rules::AGENT_NAMES;
    use pm_pycompat::pyjson::{dumps, JsonLayout};
    use std::path::Path;

    const ROLES: [&str; 4] = ["developer", "code-reviewer", "researcher", "architect"];
    const CARD_NAMES: [&str; 5] = ["developer", "code-reviewer", "researcher", "architect", "developer-hard"];
    const CLOCK: FixedUtcClock = FixedUtcClock(UtcInstant { secs: 1_796_965_567, micros: 0 });
    const FIXTURE: &str = include_str!("../tests/fixtures/codex_0_166_0_spawn_hook_payloads.json");

    struct TestHome {
        _dir: TempDir,
        home: Home,
    }

    fn test_home(conf: &[(&str, &str)], card_model: Option<&str>) -> TestHome {
        let dir = TempDir::new();
        let root = dir.path().to_path_buf();
        let pm = root.join(".project_manager");
        std::fs::create_dir_all(&pm).unwrap();
        let home = Home { root: root.clone(), board_root: pm.join("board"), local_dir: pm.join(".local"), local_conf: pm.join("local.conf") };
        set_conf(&home, conf);
        if let Some(model) = card_model {
            set_cards(&root, model);
        }
        TestHome { _dir: dir, home }
    }

    fn set_conf(home: &Home, conf: &[(&str, &str)]) {
        let text: String = conf.iter().map(|(key, value)| format!("{key}={value}\n")).collect();
        std::fs::write(&home.local_conf, text).unwrap();
    }

    fn set_cards(root: &Path, model: &str) {
        let cards = root.join(".claude").join("agents");
        std::fs::create_dir_all(&cards).unwrap();
        for name in CARD_NAMES {
            std::fs::write(cards.join(format!("{name}.md")), format!("---\nname: {name}\nmodel: \"{model}\"\n---\n\n본문\n")).unwrap();
        }
    }

    fn mapping(role: &str, harness: &str, model: &str) -> Vec<(String, String)> {
        vec![(format!("delegate.{role}.harness"), harness.into()), (format!("delegate.{role}.model"), model.into())]
    }

    fn owned(pairs: &[(String, String)]) -> Vec<(&str, &str)> {
        pairs.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect()
    }

    fn all_roles(harness: &str, model: &str) -> Vec<(String, String)> {
        let mut pairs: Vec<(String, String)> = ROLES.iter().flat_map(|role| mapping(role, harness, model)).collect();
        pairs.extend(mapping("developer.hard", harness, model));
        pairs
    }

    fn no_env() -> Env {
        Env::from_pairs(Vec::<(String, String)>::new())
    }

    fn claude_payload(agent: &str, tool: &str, cwd: &str) -> JValue {
        let cwd = pm_pycompat::pyjson::dumps_str(cwd);
        loads(&format!(r#"{{"hook_event_name":"PreToolUse","tool_name":"{tool}","tool_input":{{"subagent_type":"{agent}"}},"cwd":{cwd}}}"#)).unwrap()
    }

    fn spawn(set: &str, agent: Option<&str>, cwd: Option<&str>) -> JValue {
        let fixture = loads(FIXTURE).unwrap();
        let Some(JValue::Arr(events)) = fixture.get("tool_sets").and_then(|sets| sets.get(set)).and_then(|set| set.get("events")).cloned() else {
            panic!("fixture events")
        };
        let JValue::Obj(mut fields) = events[0].clone() else { panic!() };
        for (key, value) in fields.iter_mut() {
            if key == "tool_input" {
                let JValue::Obj(input) = value else { panic!() };
                input.retain(|(name, _)| name != "agent_type");
                if let Some(agent) = agent {
                    input.push(("agent_type".into(), JValue::Str(agent.into())));
                }
            }
        }
        fields.retain(|(key, _)| key != "cwd");
        if let Some(cwd) = cwd {
            fields.push(("cwd".into(), JValue::Str(cwd.into())));
        }
        JValue::Obj(fields)
    }

    fn start(set: &str) -> JValue {
        let fixture = loads(FIXTURE).unwrap();
        let Some(JValue::Arr(events)) = fixture.get("tool_sets").and_then(|sets| sets.get(set)).and_then(|set| set.get("events")).cloned() else {
            panic!("fixture events")
        };
        events[2].clone()
    }

    fn observation_lines(home: &Home) -> Vec<String> {
        match std::fs::read_to_string(observation_dir(home).join("codex-observations.jsonl")) {
            Ok(text) => text.lines().map(str::to_string).collect(),
            Err(_) => Vec::new(),
        }
    }

    fn permission(envelope: &JValue) -> Option<&str> {
        envelope.get("hookSpecificOutput").and_then(|output| output.get("permissionDecision")).and_then(JValue::as_str)
    }

    fn deny_reason(envelope: &JValue) -> &str {
        envelope.get("hookSpecificOutput").and_then(|output| output.get("permissionDecisionReason")).and_then(JValue::as_str).unwrap()
    }

    const CWD: &str = if cfg!(windows) { "C:\\fixture\\worktree" } else { "/fixture/worktree" };

    /// `test_four_role_mapping_matrix` — 역할 4 × claude·codex·매핑 없음: codex 매핑만 거부, 나머지는 응답 없음.
    #[test]
    fn four_role_mapping_matrix() {
        for role in ROLES {
            for mapped in ["claude", "codex", "absent"] {
                let mut conf = vec![("delegate.enabled".to_string(), "true".to_string())];
                if mapped != "absent" {
                    conf.extend(mapping(role, mapped, if mapped == "claude" { "opus" } else { "gpt-5.6" }));
                }
                let test = test_home(&owned(&conf), Some("opus"));
                let result = claude_delegate_hook(&test.home, &claude_payload(role, "Agent", CWD), &no_env()).unwrap();
                match mapped {
                    "codex" => assert_eq!(permission(result.as_ref().unwrap()), Some("deny"), "{role}"),
                    _ => assert_eq!(result, None, "{role} {mapped}"),
                }
            }
        }
    }

    /// `test_claude_hook_is_core_specialization_equivalent` — 같은 설정에서 R4-10 `decide` 의 행과 Claude 응답이 맞물린다
    /// (거부 → 거부 응답, 카드 경고 → 경고 응답, 그 밖 → 응답 없음).
    #[test]
    fn claude_hook_is_core_specialization_equivalent() {
        for role in ROLES {
            for mapped in [Some("claude"), Some("opencode"), Some(""), None] {
                for enabled in ["true", "false"] {
                    let mut conf = vec![("delegate.enabled".to_string(), enabled.to_string())];
                    if let Some(harness) = mapped {
                        conf.extend(mapping(role, harness, if harness == "claude" { "opus" } else { "fixture-model" }));
                    }
                    let test = test_home(&owned(&conf), Some("sonnet"));
                    let core = decide(&test.home.root, role, "normal", &local_config(&test.home).unwrap(), "claude", &no_env()).unwrap();
                    let hook = claude_delegate_hook(&test.home, &claude_payload(role, "Agent", CWD), &no_env()).unwrap();
                    match core.row {
                        ChannelRow::SwitchOff | ChannelRow::ConfigError | ChannelRow::Cross => assert_eq!(permission(hook.as_ref().unwrap()), Some("deny")),
                        ChannelRow::NativeCardWarning => {
                            let output = hook.as_ref().unwrap().get("hookSpecificOutput").unwrap();
                            assert_eq!(output.get("additionalContext").and_then(JValue::as_str), Some(core.reason.as_str()));
                        }
                        ChannelRow::MappingUnset | ChannelRow::NativeMatch => assert_eq!(hook, None),
                    }
                }
            }
        }
    }

    /// 스위치 꺼짐은 모든 채널을 스위치 해결 방법으로 거부하고, 스위치가 없거나 빈 값이면 허용(R4-10 넘김 둘).
    #[test]
    fn switch_off_denies_and_unset_or_blank_allows() {
        for harness in ["claude", "codex", "opencode"] {
            let mut conf = all_roles(harness, "opus");
            conf.push(("delegate.enabled".into(), "false".into()));
            let test = test_home(&owned(&conf), Some("opus"));
            let result = claude_delegate_hook(&test.home, &claude_payload("developer-hard", "Agent", CWD), &no_env()).unwrap().unwrap();
            assert_eq!(deny_reason(&result), "[delegate-channel/deny] 위임이 꺼져 있습니다 — local.conf 에 `delegate.enabled=true` 를 두거나 그 줄을 지우세요(기본 허용).");
        }
        for value in [None, Some(""), Some("  ")] {
            let mut conf = all_roles("claude", "opus");
            if let Some(value) = value {
                conf.push(("delegate.enabled".into(), value.into()));
            }
            let test = test_home(&owned(&conf), Some("opus"));
            assert_eq!(claude_delegate_hook(&test.home, &claude_payload("architect", "Agent", CWD), &no_env()).unwrap(), None, "{value:?}");
        }
    }

    /// `test_claude_four_native_cards_match_is_quiet_allow`·`…model_mismatches_are_nonblocking_hook_warnings`·
    /// `test_card_drift_warnings_name_the_fix_and_do_not_block` — 카드가 맞으면 응답 없음, 어긋나면 경고 응답(막지 않음).
    #[test]
    fn claude_card_match_is_quiet_and_drift_warns() {
        let conf = all_roles("claude", "opus");
        let quiet = test_home(&owned(&conf), Some("opus"));
        let drift = test_home(&owned(&conf), Some("sonnet"));
        for name in CARD_NAMES {
            assert_eq!(claude_delegate_hook(&quiet.home, &claude_payload(name, "Agent", CWD), &no_env()).unwrap(), None, "{name}");
            let warned = claude_delegate_hook(&drift.home, &claude_payload(name, "Agent", CWD), &no_env()).unwrap().unwrap();
            let output = warned.get("hookSpecificOutput").unwrap();
            assert_eq!(output.get("permissionDecision"), None);
            let context = output.get("additionalContext").and_then(JValue::as_str).unwrap();
            assert!(context.starts_with("[delegate-channel/warn] Claude native model 불일치(") && context.contains(&format!("card=.claude/agents/{name}.md")), "{context}");
            assert!(context.ends_with("위임은 막지 않는다"));
        }
    }

    /// `test_claude_agent_card_read_failures_raise_out_of_the_decision`·`test_missing_claude_card_names_the_card_and_init` — 카드가
    /// 없거나 못 읽으면 응답 대신 엔진 오류다(허용으로 바꾸지 않는다). 카드 읽기 실패 갈래 셋(없음, 폴더, UTF-8 아님, 깨진 머리말).
    #[test]
    fn claude_card_read_failures_are_errors() {
        let conf = all_roles("claude", "opus");
        let test = test_home(&owned(&conf), Some("opus"));
        let card = test.home.root.join(".claude").join("agents").join("architect.md");
        let hook = || claude_delegate_hook(&test.home, &claude_payload("architect", "Agent", CWD), &no_env());
        std::fs::remove_file(&card).unwrap();
        let missing = hook().unwrap_err();
        assert_eq!(missing.kind, "FileNotFoundError");
        assert_eq!(missing.detail, "에이전트 카드 .claude/agents/architect.md 가 없다 — pm-config init 으로 이 PC 의 local.conf 값으로 그린다");
        std::fs::create_dir(&card).unwrap();
        let folder = hook().unwrap_err();
        assert!(cfg!(windows) || folder.kind == "ValueError", "{folder:?}");
        std::fs::remove_dir(&card).unwrap();
        std::fs::write(&card, b"---\nmodel: \xff\n---\n").unwrap();
        assert_eq!(hook().unwrap_err().kind, "UnicodeDecodeError");
        std::fs::write(&card, "---\nmodel: 'x\n---\n").unwrap();
        assert!(hook().is_err());
    }

    /// `test_partial_or_invalid_role_mapping_is_denied_with_the_engine_reason`·`test_incomplete_config_is_denied_with_the_engine_reason`
    /// — 매핑 일부·모르는 하네스는 설정 오류 거부(Claude 응답과 Codex 다섯 칸, 관측 줄 `decision_deny`).
    #[test]
    fn partial_mapping_is_denied_with_the_engine_reason() {
        let test = test_home(&[("delegate.developer.harness", "claude")], Some("opus"));
        let claude = claude_delegate_hook(&test.home, &claude_payload("developer", "Agent", CWD), &no_env()).unwrap().unwrap();
        assert!(deny_reason(&claude).starts_with("[delegate-channel/deny] 위임 설정 오류: "), "{}", deny_reason(&claude));
        let codex = codex_pretooluse(&test.home, &spawn("v2", Some("developer"), Some(CWD)), &no_env(), &CLOCK).unwrap();
        assert_eq!(codex.get("decision").and_then(JValue::as_str), Some("block"));
        assert_eq!(codex.get("reason").and_then(JValue::as_str), Some(deny_reason(&claude)));
        let lines = observation_lines(&test.home);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""status":"decision_deny""#) && lines[0].contains(r#""role":"developer""#), "{}", lines[0]);
        let unknown = test_home(&[("delegate.developer.harness", "gemini"), ("delegate.developer.model", "x")], None);
        let result = claude_delegate_hook(&unknown.home, &claude_payload("developer", "Agent", CWD), &no_env()).unwrap().unwrap();
        assert!(deny_reason(&result).starts_with("[delegate-channel/deny] 위임 설정 오류: "));
    }

    /// `test_non_agent_or_non_delegate_role_passes_without_loading_conf` — `Agent` 가 아닌 도구, 역할이 아닌 에이전트, 글이 아닌
    /// `subagent_type` 은 설정을 읽지 않고 응답 없음(UTF-8 이 아닌 `local.conf` 로 단언). 역할이면 그 설정 오류가 엔진 오류다.
    #[test]
    fn non_agent_or_non_role_does_not_read_conf() {
        let test = test_home(&[], None);
        std::fs::write(&test.home.local_conf, b"delegate.enabled=\xff\n").unwrap();
        assert_eq!(claude_delegate_hook(&test.home, &claude_payload("developer", "Bash", CWD), &no_env()).unwrap(), None);
        assert_eq!(claude_delegate_hook(&test.home, &claude_payload("general-purpose", "Agent", CWD), &no_env()).unwrap(), None);
        let number = loads(r#"{"tool_name":"Agent","tool_input":{"subagent_type":5}}"#).unwrap();
        assert_eq!(claude_delegate_hook(&test.home, &number, &no_env()).unwrap(), None);
        assert_eq!(claude_delegate_hook(&test.home, &claude_payload("developer", "Agent", CWD), &no_env()).unwrap_err().kind, "UnicodeDecodeError");
        let general = decide_agent_input(&test.home, "general", "opencode", None, None, &no_env()).unwrap();
        assert_eq!(dumps(&general.to_json(), JsonLayout::Compact), r#"{"verdict":"allow","reason":"[delegate-channel/record] 프레임워크 역할이 아닌 에이전트(opencode/general) — 판정 대상 아님","harness":"","model":""}"#);
        let default = codex_pretooluse(&test.home, &spawn("v2", Some("default"), Some(CWD)), &no_env(), &CLOCK).unwrap();
        assert_eq!(default, JValue::Obj(vec![]));
    }

    /// Claude `tool_input` 이 객체가 아니면 형 이름을 담은 `TypeError`(없음·글·정수·실수·참거짓·배열).
    #[test]
    fn claude_tool_input_must_be_an_object() {
        let test = test_home(&[], None);
        for (input, type_name) in [("", "NoneType"), (r#","tool_input":"developer""#, "str"), (r#","tool_input":1"#, "int"),
            (r#","tool_input":1.5"#, "float"), (r#","tool_input":true"#, "bool"), (r#","tool_input":[]"#, "list"), (r#","tool_input":null"#, "NoneType")]
        {
            let payload = loads(&format!(r#"{{"tool_name":"Agent"{input}}}"#)).unwrap();
            let error = claude_delegate_hook(&test.home, &payload, &no_env()).unwrap_err();
            assert_eq!((error.kind.as_str(), error.detail), ("TypeError", format!("Claude PreToolUse 훅 입력 tool_input 이 JSON 객체가 아니다: {type_name}")));
        }
    }

    /// `test_deny_json_schema_and_remediation`·`test_hook_deny_remediation_materializes_payload_cwd` — Claude 거부 응답의 바이트와
    /// 해결 방법의 `--cwd` 가 입력 cwd 로 채워진다(공백 cwd 는 이 OS 의 셸 인용).
    #[test]
    fn claude_deny_bytes_and_cwd() {
        let test = test_home(&owned(&mapping("researcher", "opencode", "qwen3-coder")), None);
        let result = claude_delegate_hook(&test.home, &claude_payload("researcher", "Agent", CWD), &no_env()).unwrap().unwrap();
        let python = crate::delegate_channel::prescribed_interpreter();
        let reason = format!(
            "[delegate-channel/deny] conf 는 opencode/qwen3-coder — /pm-dev-delegate 스킬로 위임하라 (실행형 해결 방법: 1) 프롬프트를 파일로 저장한 뒤(경로: \
             `.project_manager/.local/delegate/manual-researcher-normal-prompt.md`) 2) backbone `{python} .project_manager/tools/pm_delegate.py --role researcher \
             --prompt-file .project_manager/.local/delegate/manual-researcher-normal-prompt.md --cwd {CWD} --ticket <T-NNNN>`)"
        );
        assert_eq!(
            dumps(&result, JsonLayout::OneLine),
            format!(r#"{{"hookSpecificOutput": {{"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": {}}}}}"#, pm_pycompat::pyjson::dumps_str(&reason))
        );
        let spaced = if cfg!(windows) { "C:\\fixture\\work tree" } else { "/fixture/work tree" };
        let quoted = pm_core::shell_render::render_shell_token(Os::CURRENT, spaced);
        let mut payload = claude_payload("researcher", "Agent", CWD);
        if let JValue::Obj(fields) = &mut payload {
            fields.retain(|(key, _)| key != "cwd");
            fields.push(("cwd".into(), JValue::Str(spaced.into())));
        }
        let result = claude_delegate_hook(&test.home, &payload, &no_env()).unwrap().unwrap();
        assert!(deny_reason(&result).contains(&format!("--cwd {quoted} --ticket")), "{}", deny_reason(&result));
        assert!(!deny_reason(&result).contains("<worktree>"));
    }

    /// `test_code_reviewer_deny_remediation_uses_the_cluster_form` — 리뷰 거부는 `--cluster` 꼴(프롬프트 파일·`--ticket` 없음).
    #[test]
    fn code_reviewer_deny_uses_the_cluster_form() {
        let mut conf = mapping("code-reviewer", "codex", "gpt");
        conf.extend(mapping("developer", "codex", "gpt"));
        let test = test_home(&owned(&conf), None);
        let review = claude_delegate_hook(&test.home, &claude_payload("code-reviewer", "Agent", CWD), &no_env()).unwrap().unwrap();
        assert!(deny_reason(&review).contains(&format!(".project_manager/tools/pm_delegate.py --role code-reviewer --cluster C-<ticket-group> --cwd {CWD}`")));
        assert!(!deny_reason(&review).contains("--prompt-file") && !deny_reason(&review).contains("--ticket"));
        let developer = claude_delegate_hook(&test.home, &claude_payload("developer", "Agent", CWD), &no_env()).unwrap().unwrap();
        assert!(deny_reason(&developer).contains("--ticket <T-NNNN>") && !deny_reason(&developer).contains("--cluster"));
    }

    /// `test_agent_name_label_and_card_map_register_atomically` — 이름표의 (역할, 등급) 집합이 R4-10 카드 표와 같다.
    #[test]
    fn agent_names_match_the_card_table() {
        let mut names: Vec<(&str, &str)> = AGENT_NAMES.iter().map(|(_, role, tier)| (*role, *tier)).collect();
        let mut cards: Vec<(&str, &str)> = CLAUDE_NATIVE_AGENT_CARDS.iter().map(|(role, tier, _)| (*role, *tier)).collect();
        names.sort();
        cards.sort();
        assert_eq!(names, cards);
        for (label, role, tier) in AGENT_NAMES {
            let card = CLAUDE_NATIVE_AGENT_CARDS.iter().find(|(r, t, _)| *r == role && *t == tier).unwrap().2;
            assert_eq!(card, format!(".claude/agents/{label}.md"));
        }
    }

    /// `test_codex_hook_cli_judges_the_agent_type_role_in_both_multi_agent_versions` — v1·v2 실측 입력 모두 `agent_type` 으로 판정하고
    /// 관측 줄에 역할을 남긴다.
    #[test]
    fn codex_judges_agent_type_in_both_versions() {
        let test = test_home(&owned(&all_roles("claude", "opus")), None);
        for set in ["v1", "v2"] {
            let result = codex_pretooluse(&test.home, &spawn(set, Some("developer"), Some(CWD)), &no_env(), &CLOCK).unwrap();
            assert_eq!(result.get("decision").and_then(JValue::as_str), Some("block"), "{set}");
        }
        let lines = observation_lines(&test.home);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|line| line.contains(r#""role":"developer""#) && line.contains(r#""hook_event_name":"PreToolUse""#)));
    }

    /// `test_codex_unknown_or_missing_agent_is_quiet_allow_without_config_load`·`test_codex_hard_profile_missing_allows_without_normal_fallback_or_warning`
    /// — 모르는·없는 에이전트와 글이 아닌 `agent_type` 은 설정을 읽지 않고 `{}`, hard 매핑이 없으면 normal 을 물려받지 않고 `{}`.
    #[test]
    fn codex_unknown_agent_and_missing_hard_mapping_allow() {
        let broken = test_home(&[], None);
        std::fs::write(&broken.home.local_conf, b"delegate.enabled=\xff\n").unwrap();
        for agent in [Some("default"), None] {
            assert_eq!(codex_pretooluse(&broken.home, &spawn("v2", agent, Some(CWD)), &no_env(), &CLOCK).unwrap(), JValue::Obj(vec![]));
        }
        let mut number = spawn("v2", None, Some(CWD));
        if let JValue::Obj(fields) = &mut number {
            for (key, value) in fields.iter_mut() {
                if key == "tool_input" {
                    *value = JValue::Str("developer".into());
                }
            }
        }
        assert_eq!(codex_pretooluse(&broken.home, &number, &no_env(), &CLOCK).unwrap(), JValue::Obj(vec![]));
        let normal_only = test_home(&owned(&mapping("developer", "claude", "opus")), None);
        assert_eq!(codex_pretooluse(&normal_only.home, &spawn("v2", Some("developer-hard"), Some(CWD)), &no_env(), &CLOCK).unwrap(), JValue::Obj(vec![]));
        assert!(observation_lines(&normal_only.home)[0].contains("역할 매핑 미설정(delegate.developer.hard.harness/.model)"));
    }

    /// `test_codex_hook_input_without_an_absolute_cwd_is_not_a_verdict_input` — cwd 가 없거나 이 OS 의 절대경로가 아니면 허용 행이어도
    /// 판정보다 먼저 `ValueError` 이고 관측 줄·잠금 파일·폴더를 만들지 않는다(설정 3가지 × 값 4가지).
    #[test]
    fn codex_relative_cwd_is_an_error_before_any_write() {
        let foreign = if cfg!(windows) { "/fixture/worktree" } else { "C:\\fixture\\worktree" };
        for conf in [vec![], all_roles("codex", "gpt"), all_roles("claude", "opus")] {
            let test = test_home(&owned(&conf), None);
            for (cwd, shown) in [(None, "None".to_string()), (Some("rel/x"), "'rel/x'".into()), (Some("   "), "'   '".into()), (Some(foreign), py_repr_str(foreign))] {
                let error = codex_pretooluse(&test.home, &spawn("v2", Some("developer"), cwd), &no_env(), &CLOCK).unwrap_err();
                assert_eq!((error.kind.as_str(), error.detail), ("ValueError", format!("Codex PreToolUse 훅 입력 cwd 가 절대경로가 아니다: {shown}")));
            }
            let mut number = spawn("v2", Some("developer"), None);
            if let JValue::Obj(fields) = &mut number {
                fields.push(("cwd".into(), JValue::Int(5)));
            }
            assert_eq!(codex_pretooluse(&test.home, &number, &no_env(), &CLOCK).unwrap_err().detail, "Codex PreToolUse 훅 입력 cwd 가 절대경로가 아니다: 5");
            assert!(!test.home.local_dir.exists(), "판정 오류 뒤에 쓴 것이 있다");
        }
    }

    /// `test_codex_cross_mapping_denies_with_both_measured_fields_and_real_cwd`·`…cli_emits_exact_measured_json_bytes` — 교차 매핑은
    /// 다섯 칸 거부 Compact 바이트, 해결 방법은 `CODEX_CI` 면 `$pm-dev-delegate` 와 공백 cwd 인용.
    #[test]
    fn codex_cross_mapping_bytes() {
        let test = test_home(&owned(&all_roles("opencode", "qwen")), None);
        let codex_env = Env::from_pairs([("CODEX_CI", "1")]);
        let spaced = if cfg!(windows) { "C:\\fixture\\work tree" } else { "/fixture/work tree" };
        let result = codex_pretooluse(&test.home, &spawn("v2", Some("developer"), Some(spaced)), &codex_env, &CLOCK).unwrap();
        let reason = result.get("reason").and_then(JValue::as_str).unwrap().to_string();
        assert!(reason.starts_with("[delegate-channel/deny] conf 는 opencode/qwen — $pm-dev-delegate 스킬로 위임하라"), "{reason}");
        assert!(reason.contains(&format!("--cwd {} --ticket <T-NNNN>`)", pm_core::shell_render::render_shell_token(Os::CURRENT, spaced))));
        let shown = pm_pycompat::pyjson::dumps_str(&reason);
        assert_eq!(
            dumps(&result, JsonLayout::Compact),
            format!(r#"{{"decision":"block","reason":{shown},"hookSpecificOutput":{{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":{shown}}},"systemMessage":{shown},"suppressOutput":false}}"#)
        );
    }

    /// `test_codex_native_mapping_allows_with_recorded_reason` — 같은 하네스 매핑은 `{}` 이고 관측 줄에 허용 사유가 남는다.
    #[test]
    fn codex_native_mapping_allows_with_recorded_reason() {
        let test = test_home(&owned(&all_roles("codex", "gpt-x")), None);
        assert_eq!(codex_pretooluse(&test.home, &spawn("v2", Some("architect"), Some(CWD)), &no_env(), &CLOCK).unwrap(), JValue::Obj(vec![]));
        let lines = observation_lines(&test.home);
        assert!(lines[0].contains(r#""status":"decision_allow","reason":"[delegate-channel/allow] conf 와 native harness 일치(codex)""#), "{}", lines[0]);
    }

    /// `test_codex_deny_observation_failure_preserves_exact_block_shape` 바꿔 옮김 — 관측 폴더 자리가 파일인 실제 OS 실패에서 거부는
    /// 다섯 칸을 지키고 사유에 경고가 붙으며, 허용은 경고 꼴, SubagentStart 는 경고 꼴이다. 판정은 바뀌지 않는다.
    #[test]
    fn observation_failure_keeps_the_verdict() {
        let test = test_home(&owned(&all_roles("opencode", "qwen")), None);
        std::fs::create_dir_all(&test.home.local_dir).unwrap();
        std::fs::write(observation_dir(&test.home), "not a dir").unwrap();
        let denied = codex_pretooluse(&test.home, &spawn("v2", Some("developer"), Some(CWD)), &no_env(), &CLOCK).unwrap();
        let JValue::Obj(fields) = &denied else { panic!() };
        assert_eq!(fields.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["decision", "reason", "hookSpecificOutput", "systemMessage", "suppressOutput"]);
        let reason = denied.get("reason").and_then(JValue::as_str).unwrap();
        assert!(reason.starts_with("[delegate-channel/deny] conf 는 opencode/qwen") && reason.contains("; [delegate-channel/warn] Codex 관측 기록 실패("), "{reason}");
        assert_eq!(denied.get("systemMessage").and_then(JValue::as_str), Some(reason));
        assert_eq!(deny_reason(&denied), reason);
        set_conf(&test.home, &owned(&all_roles("codex", "gpt")));
        let allowed = codex_pretooluse(&test.home, &spawn("v2", Some("developer"), Some(CWD)), &no_env(), &CLOCK).unwrap();
        let JValue::Obj(fields) = &allowed else { panic!() };
        assert_eq!(fields.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["systemMessage", "suppressOutput"]);
        let observed = codex_subagent_start(&test.home, &start("v2"), &CLOCK);
        let JValue::Obj(fields) = &observed else { panic!() };
        assert_eq!(fields.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["suppressOutput", "systemMessage"]);
        assert_eq!(std::fs::read_to_string(observation_dir(&test.home)).unwrap(), "not a dir");
    }

    /// SubagentStart 는 설정을 읽지 않고 줄 하나와 `{"suppressOutput": true}`. 쓰는 쪽 줄을 lint 읽기가 짝짓는다(허용 spawn + 시작 = 0건).
    #[test]
    fn subagent_start_records_without_reading_conf() {
        let test = test_home(&owned(&all_roles("codex", "gpt")), None);
        assert_eq!(codex_pretooluse(&test.home, &spawn("v2", Some("developer"), Some(CWD)), &no_env(), &CLOCK).unwrap(), JValue::Obj(vec![]));
        std::fs::write(&test.home.local_conf, b"\xff").unwrap();
        let observed = codex_subagent_start(&test.home, &start("v2"), &CLOCK);
        assert_eq!(dumps(&observed, JsonLayout::OneLine), r#"{"suppressOutput": true}"#);
        assert_eq!(scan_codex_observation_misses(&observation_dir(&test.home)).unwrap().len(), 0);
        let second = test_home(&[], None);
        codex_subagent_start(&second.home, &start("v1"), &CLOCK);
        assert_eq!(scan_codex_observation_misses(&observation_dir(&second.home)).unwrap().len(), 1);
    }

    /// decide 네 칸 한 줄(`test_decide_cli_one_json_line…` 바꿔 옮김, `test_decide_cli_surfaces_native_warning_in_stable_four_fields`)
    /// 과 기록 행·명시 등급·모르는 하네스(`test_decide_raises_for_inputs_that_are_not_decision_inputs` 바꿔 옮김).
    #[test]
    fn decide_agent_input_rows() {
        let test = test_home(&owned(&all_roles("opencode", "qwen")), None);
        let native = decide_agent_input(&test.home, "developer", "opencode", None, Some(CWD), &no_env()).unwrap();
        assert_eq!(dumps(&native.to_json(), JsonLayout::Compact), r#"{"verdict":"allow","reason":"[delegate-channel/allow] conf 와 native harness 일치(opencode)","harness":"opencode","model":"qwen"}"#);
        let hard = decide_agent_input(&test.home, "developer", " OpenCode ", Some("hard"), None, &no_env()).unwrap();
        assert_eq!((hard.verdict(), hard.reason()), ("allow", "[delegate-channel/allow] conf 와 native harness 일치(opencode)"));
        let cross = decide_agent_input(&test.home, "developer", "claude", None, Some(CWD), &no_env()).unwrap();
        assert!(cross.reason().contains(&format!("--cwd {CWD} --ticket")), "{}", cross.reason());
        let warned_home = test_home(&owned(&all_roles("claude", "opus")), Some("sonnet"));
        let warned = decide_agent_input(&warned_home.home, "architect", "claude", None, None, &no_env()).unwrap();
        let json = warned.to_json();
        assert_eq!((json.get("verdict").and_then(JValue::as_str), json.get("model").and_then(JValue::as_str)), (Some("allow"), Some("opus")));
        assert!(warned.reason().starts_with("[delegate-channel/warn]"));
        std::fs::write(&test.home.local_conf, b"\xff").unwrap();
        let record = decide_agent_input(&test.home, "general", "opencode", Some("bogus"), Some(CWD), &no_env()).unwrap();
        assert_eq!(record.verdict(), "allow");
        let gemini = decide_agent_input(&test.home, "developer", "gemini", None, None, &no_env()).unwrap_err();
        assert_eq!(gemini.detail, "위임 채널 판정 입력의 하네스를 알 수 없다: 'gemini'");
        let tier = decide_agent_input(&test.home, "researcher", "opencode", Some("hard"), None, &no_env()).unwrap_err();
        assert_eq!(tier.detail, "에이전트 'researcher' 의 티어가 아니다: 'hard'");
        assert_eq!(decide_agent_input(&test.home, "developer", "opencode", None, None, &no_env()).unwrap_err().kind, "UnicodeDecodeError");
    }

    /// 훅 입력 읽기의 다섯 오류: UTF-8 아님, JSON 아님(Python 글), 빈 입력, 겹침 상한 초과, 짝 없는 대리 코드, 객체 아님.
    #[test]
    fn read_hook_object_errors() {
        let error = |input: &[u8]| {
            let error = read_hook_object(input).unwrap_err();
            (error.kind, error.detail)
        };
        assert_eq!(error(b"{\"tool_name\":\"Agent\xff\"}").0, "UnicodeDecodeError");
        assert_eq!(error(b"{x"), ("JSONDecodeError".into(), "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)".into()));
        assert_eq!(error(b""), ("JSONDecodeError".into(), "Expecting value: line 1 column 1 (char 0)".into()));
        let deep = format!("{{\"x\":{}{}}}", "[".repeat(200), "]".repeat(200));
        assert_eq!(error(deep.as_bytes()).0, "RecursionError");
        assert_eq!(error(br#"{"subagent_type":"\ud800"}"#).0, "훅 입력");
        assert_eq!(error(b"[]"), ("TypeError".into(), "hook input JSON must be an object".into()));
        assert!(read_hook_object(br#"{"a":1}"#).is_ok());
    }
}
