//! 파이썬 대조: `tools/twoway/gen_hook_channel_cases.py` 가 Python 판 위임 채널 훅의 순수 규칙(에이전트 이름 정규화, 두 OS 의
//! 절대경로 판정, 두 OS 의 cwd 채우기, 관측 글 자르기, 역할 칸, 응답 여섯 꼴, 시각을 고정한 관측 줄)을 입력마다 돌려 적은 결과와
//! Rust 결과가 같은가(R7-03).
//!
//! 자료 한 줄은 `함수 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. cargo 시험은 Python 을 띄우지 않는다.

use pm_core::codex_observation::{bounded_observation_text, codex_spawn_role, observation_line, ObservedEvent};
use pm_core::delegate_channel_rules::{materialize_cwd, normalize_agent_name};
use pm_core::exit::EngineError;
use pm_core::hook_envelope::{codex_envelope, CodexAnswer, ObservationFailure};
use pm_core::platform::Os;
use pm_infra::clock::{now_utc, Clock, UtcInstant};
use pm_infra::user_home::pathlib_is_absolute;
use pm_pycompat::pyjson::{dumps, dumps_str, loads, JValue, JsonLayout};

const FIXTURE: &str = include_str!("fixtures/hook_channel_cases.hex");
const FUNCTIONS: [&str; 7] =
    ["normalize_agent_name", "is_absolute", "materialize_cwd", "bounded_observation_text", "codex_spawn_role", "codex_envelope", "observation_line"];
/// 생성기의 `FIXED_TIME`(2026-12-11T05:06:07.123456+00:00) — 관측 줄은 초까지만 적는다.
const FIXED_TIME: UtcInstant = UtcInstant { secs: 1_796_965_567, micros: 123_456 };

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        FIXED_TIME
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap()).collect()).unwrap()
}

fn items(args: &JValue) -> &[JValue] {
    match args {
        JValue::Arr(items) => items,
        other => panic!("인자 목록이 아니다: {other:?}"),
    }
}

fn os_of(value: &JValue) -> Os {
    match value.as_str() {
        Some("windows") => Os::Windows,
        Some("posix") => Os::Other,
        other => panic!("모르는 OS: {other:?}"),
    }
}

/// Rust 결과를 Python `json.dumps(…, separators=(",", ":"), ensure_ascii=False)` 꼴로.
fn rust_result(name: &str, args: &JValue) -> String {
    let args = items(args);
    match name {
        "normalize_agent_name" => match normalize_agent_name(args[0].as_str().unwrap(), args[1].as_str().unwrap(), args[2].as_str()) {
            Ok(Some((role, tier))) => format!("[{},{}]", dumps_str(role), dumps_str(tier)),
            Ok(None) => "null".into(),
            Err(error) => format!(r#"{{"error":{},"message":{}}}"#, dumps_str(&error.kind), dumps_str(&error.detail)),
        },
        "is_absolute" => pathlib_is_absolute(os_of(&args[0]), args[1].as_str().unwrap()).to_string(),
        "materialize_cwd" => dumps_str(&materialize_cwd(os_of(&args[0]), args[1].as_str().unwrap(), args[2].as_str())),
        "bounded_observation_text" => {
            let limit = usize::try_from(args[1].as_int().unwrap()).unwrap();
            dumps_str(&bounded_observation_text(args[0].as_str(), limit))
        }
        "codex_spawn_role" => dumps_str(&codex_spawn_role(&args[0])),
        "codex_envelope" => {
            let answer = match args[0].as_str().unwrap() {
                "allow" => CodexAnswer::Allow,
                "deny" => CodexAnswer::Deny(args[1].as_str().unwrap().to_string()),
                "observed" => CodexAnswer::Observed,
                other => panic!("모르는 답: {other}"),
            };
            let failure = match &args[2] {
                JValue::Null => None,
                JValue::Arr(pair) => Some(ObservationFailure { kind: pair[0].as_str().unwrap().into(), detail: pair[1].as_str().unwrap().into() }),
                other => panic!("실패 칸: {other:?}"),
            };
            let layout = if args[3].as_str() == Some("compact") { JsonLayout::Compact } else { JsonLayout::OneLine };
            dumps_str(&dumps(&codex_envelope(&answer, failure.as_ref()), layout))
        }
        "observation_line" => {
            let event = match args[0].as_str().unwrap() {
                "PreToolUse" => ObservedEvent::PreToolUse { verdict: args[1].as_str().unwrap(), reason: args[2].as_str().unwrap() },
                "SubagentStart" => ObservedEvent::SubagentStart,
                other => panic!("모르는 사건: {other}"),
            };
            dumps_str(&observation_line(&now_utc(&FixedClock), &event, &args[3]))
        }
        other => panic!("모르는 함수: {other}"),
    }
}

/// 자료의 사례마다 Rust 결과가 Python 결과와 같다. 함수마다 사례가 하나 이상이다.
#[test]
fn hook_channel_rules_match_python() {
    let mut counts = [0usize; FUNCTIONS.len()];
    let mut differences = Vec::new();
    for line in FIXTURE.lines().filter(|line| !line.is_empty()) {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "{line}");
        let (name, args_text, expected) = (fields[0], unhex(fields[1]), unhex(fields[2]));
        let args = loads(&args_text).unwrap();
        let actual = rust_result(name, &args);
        counts[FUNCTIONS.iter().position(|known| *known == name).unwrap()] += 1;
        if actual != expected {
            differences.push(format!("{name} {args_text}: Python {expected} / Rust {actual}"));
        }
    }
    assert!(differences.is_empty(), "{} 다름:\n{}", differences.len(), differences.join("\n"));
    for (name, count) in FUNCTIONS.iter().zip(counts) {
        assert!(count > 0, "{name} 사례 0건");
    }
}
