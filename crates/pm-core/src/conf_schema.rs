//! local.conf 문법과 키 표 (Python `domain/conf_schema.py` 의 2단계 읽기 부분).
//!
//! 값은 모두 글이다. 키는 앞뒤 공백만 떼고(대소문자·점은 그대로) 같은 키는 뒤 값이 이긴다(첫 자리 유지).
//! v1.10 구표기 키는 다리(`bridge_rules`)만 안다. 엔진은 그 키를 모르는 키로 보고 값을 읽지 않는다(다음 쓰는 `pm update` 가 옮긴다).

use crate::ctx_recovery::CtxHarness;
use crate::session_rules::module_name_ok;
use pm_pycompat::pyfmt::{py_lstrip, py_repr_str, py_splitlines, py_strip};

/// `parse` — `키=값` 줄. 뒤 값이 이긴다(파이썬 dict 대입: 첫 자리 유지).
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut conf: Vec<(String, String)> = Vec::new();
    for line in py_splitlines(text, false) {
        let stripped = py_strip(line);
        if stripped.is_empty() || stripped.starts_with('#') || !stripped.contains('=') {
            continue;
        }
        let (key, value) = stripped.split_once('=').expect("= 가 있다");
        let (key, value) = (py_strip(key).to_string(), py_strip(value).to_string());
        match conf.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => conf.push((key, value)),
        }
    }
    conf
}

/// `ConfResult` 의 2단계 부분 — 읽은 값과 읽은 파일의 표시 글.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfResult {
    pub values: Vec<(String, String)>,
    pub path: Option<String>,
}

pub fn get<'a>(values: &'a [(String, String)], key: &str) -> Option<&'a str> {
    values.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keeps_the_last_value() {
        let v = parse("# c\nidentity.user = me \nx=1\nx=2\nsession=s\nuser=old\n");
        assert_eq!(get(&v, "identity.user"), Some("me"));
        assert_eq!(get(&v, "x"), Some("2"));
        assert_eq!(get(&v, "user"), Some("old"));
    }

    fn conf(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    #[test]
    fn platform_test_commands_errors() {
        let error = |pairs: &[(&str, &str)]| platform_test_commands(&conf(pairs)).unwrap_err().to_string();
        assert_eq!(
            error(&[("qa.platforms", "core"), ("test.core.cmd", "x")]),
            "qa.platforms 이름은 [a-z0-9][a-z0-9_-]{0,31} 이어야 하며 `core`는 예약어다: 'core'"
        );
        assert_eq!(error(&[("qa.platforms", "a,a"), ("test.a.cmd", "x")]), "qa.platforms 중복 선언: 'a,a'");
        // 미선언 명령 키는 local.conf 의 키 순서 그대로 잇는다(정렬하지 않는다).
        assert_eq!(
            error(&[("test.z.cmd", "y"), ("qa.platforms", "a"), ("test.a.cmd", "x"), ("test.y.cmd", "q")]),
            "qa.platforms 미선언 platform command: test.z.cmd, test.y.cmd"
        );
        assert_eq!(error(&[("qa.platforms", "a"), ("test.a.cmd", "   ")]), "qa.platforms 선언에 필요한 `test.a.cmd`가 없거나 비어 있다");
        assert_eq!(PlatformCommandsError::TYPE_NAME, "값 오류");
        // 이름과 명령은 Python strip 으로 다듬는다(U+001C~U+001F 포함).
        let resolved = platform_test_commands(&conf(&[("qa.platforms", "\x1fa\x1f, b"), ("test.a.cmd", "x"), ("test.b.cmd", "\x1cy\x1f")])).unwrap();
        assert_eq!(resolved, conf(&[("a", "x"), ("b", "y")]));
        assert!(platform_test_commands(&conf(&[("qa.platforms", "  ")])).unwrap().is_empty());
    }


    /// `test_nonstandard_compares_only_keys_that_declare_a_default`, `test_recommended_for_is_not_a_default`,
    /// `test_recommended_keys_are_real_role_and_tier_combinations`, `test_harness_window_member_label_default_and_rule` 의 기본값 몫.
    /// 모든 선언 묶음이 `KEY_GROUPS` 안이고 스위치 키는 실명 키이며 스위치에 묶이지 않는다.
    #[test]
    fn received_registry_definitions() {
        let values: Vec<(String, String)> = [
            ("ctx.compact_at_pct", "85"),
            ("harness.claude.ctx_window_tokens", "1000000"),
            ("ctx.precompact_at_pct", "80"),
            ("runtime.py", "python3"),
            ("additional_reviewer.timeout", "900"),
            ("nope.nope", "1"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let owned = |k: &str, v: &str, d: &str| (k.to_string(), v.to_string(), d.to_string());
        assert_eq!(
            nonstandard(&values),
            [owned("ctx.compact_at_pct", "85", "90"), owned("harness.claude.ctx_window_tokens", "1000000", "200000")]
        );
        assert_eq!(recommended_for("delegate.developer.model"), Some("sonnet"));
        assert_eq!(recommended_for("delegate.developer.hard.reasoning"), Some("high"));
        assert_eq!(default_for("delegate.developer.model"), None);
        for key in ["delegate.developer.fallback.model", "additional_reviewer.model", "nope.nope", "delegate.researcher.hard.model"] {
            assert_eq!(recommended_for(key), None, "{key}");
        }
        assert_eq!(role_tiers("developer"), DELEGATE_TIERS);
        assert_eq!(role_tiers("architect"), ["", ".fallback"]);
        let combinations: Vec<String> =
            ROLE_CHOICES.iter().flat_map(|role| role_tiers(role).into_iter().map(move |tier| format!("{role}{tier}"))).collect();
        for (name, suffixes) in DELEGATE_RECOMMENDED {
            assert!(combinations.contains(&name.to_string()), "{name}");
            assert_eq!(suffixes.map(|(suffix, _)| suffix), ROLE_SUFFIXES, "{name}");
        }
        for harness in CtxHarness::ALL {
            let key = format!("harness.{}.ctx_window_tokens", harness.as_str());
            assert_eq!((default_for(&key), unset_for(&key)), (Some("200000"), None), "{key}");
        }
        assert_eq!(harness_suffixes("agy"), ["idle_timeout", "wall_timeout"]);
        assert_eq!(unknown_keys(&[("harness.agy.ctx_window_tokens".into(), "1".into()), ("harness.agy.idle_timeout".into(), "9".into())]), ["harness.agy.ctx_window_tokens"]);
        assert_eq!(unset_for("harness.claude.idle_timeout"), Some(TOOL_DEFAULT_TIME));
        assert_eq!(unset_for("nope.nope"), None);
        for (_, spec) in KEY_REGISTRY.iter().chain(PATTERN_REGISTRY) {
            assert!(KEY_GROUPS.contains(&spec.group), "{}", spec.group);
        }
        for (key, _) in MASTER_SWITCHES {
            assert!(is_known_key(key) && key_spec(key).unwrap().governed_by.is_none(), "{key}");
        }
        assert_eq!(DELEGATE_ENABLED_VALUES, ["true", "1", "yes", "on"]);
    }
}

// ── 설정 키 표 (Python `conf_schema.py` 의 키 표와 `_set_conf_keys`) ──────────
//
// 키 표는 Python 선언 순서와 글을 바이트 그대로 옮겼다(비교 자료 `key_spec`·`registry` 묶음이 본다). `runtime.py` 는 두지
// 않는다(3단계 설계 PM 결정 P4: Rust 판은 파이썬 실행 파일 설정을 쓰지 않는다). 그래서 필수 키가 없다.

pub const HARNESS_CHOICES: [&str; 4] = ["claude", "codex", "opencode", "agy"];
pub const ROLE_CHOICES: [&str; 5] = ["developer", "researcher", "architect", "code-reviewer", "qa"];
/// 티어(`delegate.<role>.hard.*`)를 갖는 역할.
pub const TIERED_ROLES: [&str; 1] = ["developer"];
/// 안내 문서 자리 글 → 키 (`OPERATIONAL_CONF_KEYS`, 선언 순서 4개).
pub const OPERATIONAL_CONF_KEYS: [(&str, &str); 4] = [
    ("PROJECT_NAME", "project.name"),
    ("PROJECT_TAGLINE", "project.tagline"),
    ("DATE", "project.date"),
    ("OPENCODE_PRO_MODEL", "harness.opencode.pro_model"),
];
/// 역할 키의 값 종류 접미(`_ROLE_SUFFIXES`).
pub const ROLE_SUFFIXES: [&str; 3] = ["harness", "model", "reasoning"];
/// 역할 키의 티어 조합(`_DELEGATE_TIERS`, `delegate_pattern_for` 가 읽는 닫힌 문법과 같은 순서).
pub const DELEGATE_TIERS: [&str; 4] = ["", ".hard", ".fallback", ".hard.fallback"];
/// 역할 위임의 권장 조합(`DELEGATE_RECOMMENDED`) — `<role><tier>` 별 접미마다 권장값. 기본값이 아니다(저장 전에는 효과 없음).
pub const DELEGATE_RECOMMENDED: [(&str, [(&str, &str); 3]); 5] = [
    ("developer", [("harness", "claude"), ("model", "sonnet"), ("reasoning", "high")]),
    ("developer.hard", [("harness", "claude"), ("model", "opus"), ("reasoning", "high")]),
    ("researcher", [("harness", "claude"), ("model", "sonnet"), ("reasoning", "medium")]),
    ("architect", [("harness", "claude"), ("model", "opus"), ("reasoning", "xhigh")]),
    ("code-reviewer", [("harness", "claude"), ("model", "opus"), ("reasoning", "xhigh")]),
];
/// 표시 묶음(`KEY_GROUPS`) — 키 표와 설정 화면의 절 순서.
pub const KEY_GROUPS: [&str; 8] = ["project", "runtime", "identity", "upstream", "ctx", "harness", "delegate", "additional_reviewer"];
/// 절을 켜는 키와 꺼져 있을 때 그 절의 나머지 칸에 붙는 한 줄(`_MASTER_SWITCHES`, 선언 순서).
pub const MASTER_SWITCHES: [(&str, &str); 2] = [
    ("additional_reviewer.harness", "교차 검토 도구를 정해야 쓰입니다."),
    ("delegate.enabled", "위임 사용이 켜져 있어야 쓰입니다."),
];
/// 도구·모델·생각 깊이를 한 세트로 읽는 교차 검토 묶음의 이름(`_REVIEWER_UNIT`).
pub const REVIEWER_UNIT: &str = "additional_reviewer";
/// 도구 키의 접미(`_HARNESS_SUFFIXES`).
const HARNESS_SUFFIXES: [&str; 4] = ["idle_timeout", "wall_timeout", WINDOW_HARNESS_SUFFIX, "pro_model"];
const WINDOW_HARNESS_SUFFIX: &str = "ctx_window_tokens";
/// 도구 키 가운데 안내 문서 렌더만 읽는 접미 — 렌더 표(`OPERATIONAL_CONF_KEYS`)에 그 도구 키가 있을 때만 있다.
const RENDERED_HARNESS_SUFFIX: &str = "pro_model";
pub const HARNESS_PATTERN: &str = "harness.<name>.{idle_timeout,wall_timeout,ctx_window_tokens,pro_model}";
pub const DELEGATE_ROLE_PATTERN: &str = "delegate.<role>[.hard][.fallback].{harness,model,reasoning}";
pub const DELEGATE_ALIAS_PATTERN: &str = "delegate.model_alias.<name>";
pub const PLATFORM_TEST_PATTERN: &str = "test.<platform>.cmd";
/// `_PLATFORM_NAME_RE`(`[a-z0-9][a-z0-9_-]{0,31}` 전체 일치)의 길이 상한.
const PLATFORM_NAME_MAX: usize = 32;
/// 운영체제 이름으로 쓰지 못하는 이름.
const PLATFORM_NAME_RESERVED: &str = "core";
/// 운영체제 목록 키(`qa.platforms`)와 그 구분자.
const QA_PLATFORMS_KEY: &str = "qa.platforms";
const QA_PLATFORMS_SEPARATOR: char = ',';

/// 추론 강도 허용값(`REASONING_ALLOWED`, 선언 순서). opencode 는 표에 없다(모델 목록 조회의 variants 에서 얻는다).
pub const REASONING_ALLOWED: [(&str, [&str; 5]); 2] = [
    ("codex", ["low", "medium", "high", "xhigh", "max"]),
    ("claude", ["low", "medium", "high", "xhigh", "max"]),
];

/// 하네스 진행 신호 종류(`PROGRESS_SIGNAL_*`): 줄 단위 이벤트, 평문 증분, 종료 때 한 덩어리.
/// `delegate.enabled` 의 켜짐 값(소문자로 본 값, 설정 화면이 보여 주는 목록)과 꺼짐 값. 둘 밖의 값은 오류다(R4-06 D2).
pub const DELEGATE_ENABLED_VALUES: [&str; 4] = ["true", "1", "yes", "on"];
pub const DELEGATE_DISABLED_VALUES: [&str; 4] = ["false", "0", "no", "off"];

pub const PROGRESS_SIGNAL_EVENT_STREAM: &str = "event-stream";
pub const PROGRESS_SIGNAL_PLAINTEXT: &str = "plaintext";
pub const PROGRESS_SIGNAL_NONE: &str = "none";
/// `PROGRESS_SIGNAL_KINDS` — Python frozenset 을 `sorted()` 로 보이는 자리와 같은 정렬 순서.
pub const PROGRESS_SIGNAL_KINDS: [&str; 3] = [PROGRESS_SIGNAL_EVENT_STREAM, PROGRESS_SIGNAL_NONE, PROGRESS_SIGNAL_PLAINTEXT];

/// 기본 시간을 도구마다 따로 가진 키가 안 채워졌을 때.
const TOOL_DEFAULT_TIME: &str = "도구마다 정해진 기본 시간을 씁니다.";
/// 안내 문서에 박히는 키가 안 채워졌을 때.
const RENDER_ONLY_UNSET: &str = "평소에는 영향이 없습니다. 안내 문서를 다시 그릴 때 이 자리가 남아 있으면 채우라며 멈춥니다.";

/// 키 하나의 선언(Python `KeySpec`). 기본값이 없으면 `unset` 이 있어야 한다(시험이 본다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySpec {
    pub label: &'static str,
    pub description: &'static str,
    pub default: Option<&'static str>,
    pub required: bool,
    pub group: &'static str,
    pub choices: Option<&'static str>,
    pub unset: Option<&'static str>,
    pub governed_by: Option<&'static str>,
}

/// 실명 키 23개, Python 선언 순서(P4 로 `runtime.py` 를, R9-03 으로 `upstream.rev`·`upstream.seen_rev` 를 뺐다).
pub const KEY_REGISTRY: &[(&str, KeySpec)] = &[
    (
        "project.name",
        KeySpec {
            label: "프로젝트 이름",
            description: "안내 문서(CLAUDE.md 등)에 들어갈 이름입니다.",
            default: None, required: false, group: "project", choices: None,
            unset: Some(RENDER_ONLY_UNSET), governed_by: None,
        },
    ),
    (
        "project.tagline",
        KeySpec {
            label: "한 줄 소개",
            description: "안내 문서 첫머리에 들어갈 소개입니다.",
            default: None, required: false, group: "project", choices: None,
            unset: Some(RENDER_ONLY_UNSET), governed_by: None,
        },
    ),
    (
        "project.date",
        KeySpec {
            label: "기준 날짜",
            description: "안내 문서에 적을 날짜입니다.",
            default: None, required: false, group: "project", choices: None,
            unset: Some(RENDER_ONLY_UNSET), governed_by: None,
        },
    ),
    (
        "qa.platforms",
        KeySpec {
            label: "테스트할 운영체제 목록",
            description: "쉼표로 구분합니다(예: linux, windows). 적으면 운영체제마다 테스트 명령을 따로 정해야 하고, 적은 순서대로 실행합니다.",
            default: None, required: false, group: "runtime", choices: None,
            unset: Some("운영체제 구분 없이 테스트 명령 하나만 실행합니다."), governed_by: None,
        },
    ),
    (
        "qa.live.cmd",
        KeySpec {
            label: "릴리즈 라이브 시험 명령",
            description: "릴리즈 기록(`pm board live-test record`)이 코드 트리에서 실행할 명령입니다. 종료 코드 0 이면 통과로 기록합니다.",
            default: None, required: false, group: "runtime", choices: None,
            unset: Some("릴리즈 기록이 아무것도 실행하지 않고 멈춥니다."), governed_by: None,
        },
    ),
    (
        "identity.user",
        KeySpec {
            label: "내 계정",
            description: "작업 기록에 남길 이름입니다.",
            default: None, required: false, group: "identity", choices: None,
            unset: Some("git 설정의 이메일을 씁니다. 그것도 없으면 이름 없이 기록합니다."), governed_by: None,
        },
    ),
    (
        "upstream.path",
        KeySpec {
            label: "원본 위치",
            description: "업데이트를 받아올 개발 checkout 폴더입니다.",
            default: None, required: false, group: "upstream", choices: None,
            unset: Some("릴리즈에서 받습니다."), governed_by: None,
        },
    ),
    (
        "ctx.checkpoint_at_pct",
        KeySpec {
            label: "중간 기록 권고 (%)",
            description: "도구별 사용 한도 대비 쓴 컨텍스트가 이 비율 이상이 되면 중간 기록을 권합니다. 작업은 계속합니다.",
            default: Some("70"), required: false, group: "ctx", choices: None,
            unset: None, governed_by: None,
        },
    ),
    (
        "ctx.precompact_at_pct",
        KeySpec {
            label: "압축 임박 경고 (%)",
            description: "쓴 컨텍스트가 이 비율 이상이 되면 자동 압축이 곧 일어난다고 보고 마지막으로 중간 기록을 권합니다. 작업을 멈추거나 세션을 바꾸지는 않습니다.",
            default: Some("80"), required: false, group: "ctx", choices: None,
            unset: None, governed_by: None,
        },
    ),
    (
        "ctx.compact_at_pct",
        KeySpec {
            label: "압축 (%)",
            description: "쓴 컨텍스트가 이 비율에 닿으면 자동 압축하도록 각 도구의 설정 파일에 압축 지점을 씁니다. Codex·opencode 는 그 지점에서, Claude Code 는 그보다 조금 앞에서 압축합니다.",
            default: Some("90"), required: false, group: "ctx", choices: None,
            unset: None, governed_by: None,
        },
    ),
    (
        "delegate.enabled",
        KeySpec {
            label: "위임 사용",
            description: "끄면 다른 도구에 작업을 맡기지 않습니다.",
            default: Some("true"), required: false, group: "delegate", choices: None,
            unset: None, governed_by: None,
        },
    ),
    (
        "delegate.timeout",
        KeySpec {
            label: "위임 최대 실행 시간 (초)",
            description: "이 시간을 넘으면 중단합니다.",
            default: None, required: false, group: "delegate", choices: None,
            unset: Some(TOOL_DEFAULT_TIME), governed_by: Some("delegate.enabled"),
        },
    ),
    (
        "delegate.idle_timeout",
        KeySpec {
            label: "위임 응답 없을 때 대기 (초)",
            description: "이만큼 출력이 없으면 멈춘 것으로 봅니다.",
            default: None, required: false, group: "delegate", choices: None,
            unset: Some(TOOL_DEFAULT_TIME), governed_by: Some("delegate.enabled"),
        },
    ),
    (
        "additional_reviewer.harness",
        KeySpec {
            label: "교차 검토 도구",
            description: "다른 모델로 한 번 더 검토할 때 쓸 도구입니다. 모델과 함께 채웁니다.",
            default: None, required: false, group: "additional_reviewer", choices: Some("harness"),
            unset: Some("교차 검토를 하지 않습니다."), governed_by: None,
        },
    ),
    (
        "additional_reviewer.model",
        KeySpec {
            label: "교차 검토 모델",
            description: "그 도구가 받는 표기 그대로 적습니다.",
            default: None, required: false, group: "additional_reviewer", choices: Some("model"),
            unset: Some("교차 검토를 하지 않습니다."), governed_by: None,
        },
    ),
    (
        "additional_reviewer.reasoning",
        KeySpec {
            label: "교차 검토 생각 깊이",
            description: "고를 수 있는 값은 도구마다 다릅니다.",
            default: None, required: false, group: "additional_reviewer", choices: Some("reasoning"),
            unset: Some("교차 검토를 하지 않습니다."), governed_by: None,
        },
    ),
    (
        "additional_reviewer.rounds_max",
        KeySpec {
            label: "교차 검토 최대 횟수",
            description: "한 건을 다시 볼 최대 횟수입니다.",
            default: Some("2"), required: false, group: "additional_reviewer", choices: None,
            unset: None, governed_by: Some("additional_reviewer.harness"),
        },
    ),
    (
        "additional_reviewer.incomplete_rounds_max",
        KeySpec {
            label: "교차 검토 재시도 횟수",
            description: "결과 없이 끝난 호출을 다시 부를 최대 횟수입니다.",
            default: Some("2"), required: false, group: "additional_reviewer", choices: None,
            unset: None, governed_by: Some("additional_reviewer.harness"),
        },
    ),
    (
        "additional_reviewer.session_budget",
        KeySpec {
            label: "교차 검토 세션당 총 횟수",
            description: "한 세션에서 쓸 수 있는 전체 호출 수입니다.",
            default: Some("24"), required: false, group: "additional_reviewer", choices: None,
            unset: None, governed_by: Some("additional_reviewer.harness"),
        },
    ),
    (
        "additional_reviewer.paths",
        KeySpec {
            label: "교차 검토할 폴더",
            description: "쉼표나 공백으로 구분한 경로 목록입니다.",
            default: Some("src/,tests/,scripts/"), required: false, group: "additional_reviewer", choices: None,
            unset: None, governed_by: Some("additional_reviewer.harness"),
        },
    ),
    (
        "additional_reviewer.timeout",
        KeySpec {
            label: "교차 검토 최대 실행 시간 (초)",
            description: "이 시간을 넘으면 중단합니다.",
            default: None, required: false, group: "additional_reviewer", choices: None,
            unset: Some(TOOL_DEFAULT_TIME), governed_by: Some("additional_reviewer.harness"),
        },
    ),
    (
        "additional_reviewer.idle_timeout",
        KeySpec {
            label: "교차 검토 응답 없을 때 대기 (초)",
            description: "이만큼 출력이 없으면 멈춘 것으로 봅니다.",
            default: None, required: false, group: "additional_reviewer", choices: None,
            unset: Some(TOOL_DEFAULT_TIME), governed_by: Some("additional_reviewer.harness"),
        },
    ),
    (
        "additional_reviewer.progress_signal",
        KeySpec {
            label: "교차 검토 진행 출력 형식",
            description: "그 도구가 진행 상황을 어떤 모양으로 내는지 정합니다.",
            default: None, required: false, group: "additional_reviewer", choices: Some("progress_signal"),
            unset: Some("도구에 맞춰 자동으로 고릅니다."), governed_by: Some("additional_reviewer.harness"),
        },
    ),
];
/// 패턴 키군 4개, 선언 순서.
pub const PATTERN_REGISTRY: &[(&str, KeySpec)] = &[
    (
        HARNESS_PATTERN,
        KeySpec {
            label: "도구마다 따로 정하는 값",
            description: "실행 시간·대기 시간·사용 한도(압축 지점과 경고의 기준)와 안내 문서에 적을 모델 이름입니다. 설정한 희망 기준을 보존하며, 실제 적용 기준은 독립 근거로 확인한 모델의 가용 한도 이하로 제한합니다.",
            default: None, required: false, group: "harness", choices: None,
            unset: Some(TOOL_DEFAULT_TIME), governed_by: None,
        },
    ),
    (
        DELEGATE_ROLE_PATTERN,
        KeySpec {
            label: "역할별 담당 도구",
            description: "역할마다 도구·모델·생각 깊이를 한 묶음으로 정합니다. 실패 시 대신 쓸 묶음을 따로 둘 수 있습니다(어려운 작업용 묶음은 구현만).",
            default: None, required: false, group: "delegate", choices: None,
            unset: Some("이 역할로 위임하면 설정이 없다며 멈춥니다."), governed_by: Some("delegate.enabled"),
        },
    ),
    (
        DELEGATE_ALIAS_PATTERN,
        KeySpec {
            label: "모델 별칭",
            description: "같은 모델의 다른 표기를 한 이름으로 묶습니다. 구현과 검토가 같은 모델인지 볼 때만 씁니다.",
            default: None, required: false, group: "delegate", choices: None,
            unset: Some("표기가 다르면 다른 모델로 봅니다."), governed_by: None,
        },
    ),
    (
        PLATFORM_TEST_PATTERN,
        KeySpec {
            label: "운영체제별 테스트 명령",
            description: "위 '테스트할 운영체제 목록'에 적은 이름마다 하나씩 정합니다. 목록에 없는 이름은 모르는 항목으로 표시합니다.",
            default: None, required: false, group: "runtime", choices: None,
            unset: Some("목록에 적은 운영체제면 테스트가 멈춥니다."), governed_by: None,
        },
    ),
];

/// `harness.<name>.*` 의 접미별 기본값(`_HARNESS_MEMBER_DEFAULTS`).
const HARNESS_MEMBER_DEFAULTS: [(&str, &str); 1] = [("ctx_window_tokens", "200000")];
/// `harness.<name>.*` 의 접미별 안 채웠을 때(`_HARNESS_MEMBER_UNSET`).
const HARNESS_MEMBER_UNSET: [(&str, &str); 3] = [
    ("idle_timeout", TOOL_DEFAULT_TIME),
    ("wall_timeout", TOOL_DEFAULT_TIME),
    ("pro_model", "안내 문서의 모델 자리를 TODO 로 남깁니다."),
];
/// 역할 묶음이 안 채워졌을 때 — 티어마다 다르다(`_DELEGATE_TIER_UNSET`).
const DELEGATE_TIER_UNSET: [(&str, &str); 4] = [
    ("", "이 역할로 위임하면 설정이 없다며 멈춥니다."),
    (".hard", "어려운 작업 위임이 멈춥니다. 보통 묶음으로 대신하지 않습니다."),
    (".fallback", "실패하면 대신 쓰지 않고 실패로 끝납니다."),
    (".hard.fallback", "실패하면 대신 쓰지 않고 실패로 끝납니다."),
];

fn lookup(table: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(name, _)| *name == key).map(|(_, value)| *value)
}

fn registry_spec(key: &str) -> Option<KeySpec> {
    KEY_REGISTRY.iter().find(|(name, _)| *name == key).map(|(_, spec)| *spec)
}

fn pattern_spec(pattern: &str) -> KeySpec {
    PATTERN_REGISTRY.iter().find(|(name, _)| *name == pattern).map(|(_, spec)| *spec).expect("패턴 이름은 표에 있다")
}

/// `key in KNOWN_KEYS` — 실명 키 표에 있는가.
pub fn is_known_key(key: &str) -> bool {
    registry_spec(key).is_some()
}

/// `key_spec(key)` — 실명은 표에서, 패턴 키는 그 군에서 해소한다(모르는 키는 None). 패턴 멤버는 칸을 채운 사본이다.
pub fn key_spec(key: &str) -> Option<KeySpec> {
    if let Some(spec) = registry_spec(key) {
        return Some(spec);
    }
    let pattern = pattern_for(key)?;
    let spec = pattern_spec(pattern);
    let suffix = key.rsplit_once('.').map(|(_, suffix)| suffix).expect("패턴 키에는 점이 있다");
    if pattern == DELEGATE_ROLE_PATTERN {
        // 값 종류(harness/model/reasoning)는 이 키의 접미, 안 채웠을 때는 티어마다 다르다.
        let after_role = key["delegate.".len()..].split_once('.').map(|(_, rest)| rest).expect("역할 뒤 마디가 있다");
        let tier = after_role.rsplit_once('.').map(|(tier, _)| format!(".{tier}")).unwrap_or_default();
        let choices = ROLE_SUFFIXES.iter().find(|name| **name == suffix).copied();
        return Some(KeySpec { choices, unset: lookup(&DELEGATE_TIER_UNSET, &tier), ..spec });
    }
    if pattern == HARNESS_PATTERN {
        return Some(KeySpec {
            default: lookup(&HARNESS_MEMBER_DEFAULTS, suffix),
            unset: lookup(&HARNESS_MEMBER_UNSET, suffix),
            choices: (suffix == RENDERED_HARNESS_SUFFIX).then_some("model"),
            ..spec
        });
    }
    Some(spec)
}

/// `default_for(key)` — 엔진 기본값(conf 표기 그대로). 선언이 없거나 모르는 키면 None.
pub fn default_for(key: &str) -> Option<&'static str> {
    key_spec(key)?.default
}

/// `unset_for(key)` — 이 키를 안 채웠을 때 일어나는 일 한 문장(기본값이 있으면 None, 모르는 키도 None).
pub fn unset_for(key: &str) -> Option<&'static str> {
    key_spec(key)?.unset
}

/// `recommended_for(key)` — 역할 위임 키의 권장값(근거 있는 자리만, 기본값이 아니다). 그 밖의 키는 None.
pub fn recommended_for(key: &str) -> Option<&'static str> {
    if pattern_for(key) != Some(DELEGATE_ROLE_PATTERN) {
        return None;
    }
    let (role_tier, suffix) = key["delegate.".len()..].rsplit_once('.').expect("역할 키에는 접미가 있다");
    let (_, values) = DELEGATE_RECOMMENDED.iter().find(|(name, _)| *name == role_tier)?;
    values.iter().find(|(name, _)| *name == suffix).map(|(_, value)| *value)
}

/// `nonstandard(values)` — 기본값이 선언된 키 가운데 값이 기본과 다른 것 `(키, 값, 기본값)`, 키 순(Python `sorted(… .items())`).
pub fn nonstandard(values: &[(String, String)]) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = values
        .iter()
        .filter_map(|(key, value)| {
            default_for(key).filter(|default| default != value).map(|default| (key.clone(), value.clone(), default.to_string()))
        })
        .collect();
    out.sort();
    out
}

/// `_role_tiers(role)` — 그 역할에 실제로 있는 티어 조합(티어 없는 역할은 hard 를 뺀다).
pub fn role_tiers(role: &str) -> Vec<&'static str> {
    DELEGATE_TIERS.iter().copied().filter(|tier| TIERED_ROLES.contains(&role) || !tier.contains(".hard")).collect()
}

/// `required_keys()` — 없으면 핵심 명령이 못 도는 키(선언 순서). P4 로 빈 목록이다.
pub fn required_keys() -> Vec<&'static str> {
    KEY_REGISTRY.iter().filter(|(_, spec)| spec.required).map(|(name, _)| *name).collect()
}

/// `missing_required(values)` — 값에 선언 자체가 없는 필수 키(빈 글은 있음).
pub fn missing_required(values: &[(String, String)]) -> Vec<&'static str> {
    required_keys().into_iter().filter(|key| get(values, key).is_none()).collect()
}

/// `unknown_keys(values)` — 표에 없고 패턴 키도 아닌 키(값의 순서). v1.10 구표기 키도 모르는 키다. `qa.platforms` 에 선언되지 않은
/// `test.<이름>.cmd` 는 먼저 모르는 키다.
pub fn unknown_keys(values: &[(String, String)]) -> Vec<String> {
    let declared: Vec<&str> = get(values, QA_PLATFORMS_KEY)
        .unwrap_or("")
        .split(QA_PLATFORMS_SEPARATOR)
        .map(py_strip)
        .filter(|name| !name.is_empty())
        .collect();
    let mut out = Vec::new();
    for (key, _) in values {
        if let Some(name) = platform_command_name(key) {
            if !declared.contains(&name) {
                out.push(key.clone());
                continue;
            }
        }
        if is_known_key(key) || pattern_for(key).is_some() {
            continue;
        }
        out.push(key.clone());
    }
    out
}

/// `pattern_for(key)` — 이 키가 속한 패턴 군의 표시 이름(어느 군도 아니면 None).
pub fn pattern_for(key: &str) -> Option<&'static str> {
    let segments: Vec<&str> = key.split('.').collect();
    if segments.len() < 2 {
        return None;
    }
    match segments[0] {
        "harness" => (segments.len() == 3
            && HARNESS_CHOICES.contains(&segments[1])
            && harness_suffixes(segments[1]).contains(&segments[2]))
        .then_some(HARNESS_PATTERN),
        "delegate" => delegate_pattern_for(&segments[1..]),
        "test" => platform_command_name(key).map(|_| PLATFORM_TEST_PATTERN),
        _ => None,
    }
}

/// `platform_test_commands` 가 던지는 Python `ValueError`. 표시 글은 Python 글 그대로다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformCommandsError(String);

impl PlatformCommandsError {
    pub const TYPE_NAME: &'static str = "값 오류";
}

impl std::fmt::Display for PlatformCommandsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlatformCommandsError {}

/// `platform_test_commands(values)` — `qa.platforms` 선언을 선언 순서의 `(이름, 명령)` 으로 푼다. 선언이 없거나 빈칸이면 빈
/// 목록이고, 선언이 있으면 이름 규칙·중복·미선언 명령 키·빈 명령을 오류로 올린다.
pub fn platform_test_commands(values: &[(String, String)]) -> Result<Vec<(String, String)>, PlatformCommandsError> {
    let Some(raw) = get(values, QA_PLATFORMS_KEY) else { return Ok(Vec::new()) };
    if py_strip(raw).is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<&str> = raw.split(QA_PLATFORMS_SEPARATOR).map(py_strip).collect();
    if let Some(name) = names.iter().find(|name| !is_platform_name(name) || **name == PLATFORM_NAME_RESERVED) {
        return Err(PlatformCommandsError(format!(
            "qa.platforms 이름은 [a-z0-9][a-z0-9_-]{{0,31}} 이어야 하며 `core`는 예약어다: {}",
            py_repr_str(name)
        )));
    }
    let distinct: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    if distinct.len() != names.len() {
        return Err(PlatformCommandsError(format!("qa.platforms 중복 선언: {}", py_repr_str(raw))));
    }
    let orphaned: Vec<&str> = values
        .iter()
        .filter(|(key, _)| platform_command_name(key).is_some_and(|name| !distinct.contains(name)))
        .map(|(key, _)| key.as_str())
        .collect();
    if !orphaned.is_empty() {
        return Err(PlatformCommandsError(format!("qa.platforms 미선언 platform command: {}", orphaned.join(", "))));
    }
    let mut resolved = Vec::with_capacity(names.len());
    for name in names {
        let key = format!("test.{name}.cmd");
        let command = py_strip(get(values, &key).unwrap_or(""));
        if command.is_empty() {
            return Err(PlatformCommandsError(format!("qa.platforms 선언에 필요한 `{key}`가 없거나 비어 있다")));
        }
        resolved.push((name.to_string(), command.to_string()));
    }
    Ok(resolved)
}

/// `_PLATFORM_NAME_RE` 전체 일치 — 1~32 글자, 첫 글자 ASCII 소문자·숫자, 나머지는 거기에 `_`·`-`.
pub fn is_platform_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else { return false };
    name.chars().count() <= PLATFORM_NAME_MAX
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// `_platform_command_name(key)` — 정확한 `test.<name>.cmd` 키면 name.
fn platform_command_name(key: &str) -> Option<&str> {
    let segments: Vec<&str> = key.split('.').collect();
    (segments.len() == 3
        && segments[0] == "test"
        && segments[2] == "cmd"
        && is_platform_name(segments[1])
        && segments[1] != PLATFORM_NAME_RESERVED)
        .then(|| segments[1])
}

/// 이 난이도의 설정 묶음 이름 — 그 모듈의 칸이 하나라도 적혀 있으면 `developer.<모듈>`, 아니면 `developer`. 반만 찬 묶음을 다른 묶음의 값으로
/// 메우지 않게 하려고 하나라도 있으면 모듈의 것이다.
pub fn developer_unit(conf: &[(String, String)], module: Option<&str>, hard: bool) -> String {
    const DEVELOPER: &str = "developer";
    let tier = if hard { ".hard" } else { "" };
    let filled = |module: &str| {
        let written = |suffix: &str| get(conf, &format!("delegate.{DEVELOPER}.{module}{tier}.{suffix}")).is_some_and(|value| !py_strip(value).is_empty());
        ROLE_SUFFIXES.into_iter().any(written)
    };
    match module.filter(|module| filled(module)) {
        Some(module) => format!("{DEVELOPER}.{module}"),
        None => DEVELOPER.to_string(),
    }
}

/// `_delegate_pattern_for(rest)` — `delegate.` 아래 닫힌 문법(역할 키와 모델 별칭 표). `developer` 뒤에는 모듈 이름 하나가 올 수 있다.
fn delegate_pattern_for(rest: &[&str]) -> Option<&'static str> {
    let (&role, mut tail) = rest.split_first()?;
    if role == "model_alias" {
        return (rest.len() == 2 && !rest[1].is_empty()).then_some(DELEGATE_ALIAS_PATTERN);
    }
    if !ROLE_CHOICES.contains(&role) {
        return None;
    }
    let of_module = TIERED_ROLES.contains(&role) && tail.len() > 1 && !["hard", "fallback"].contains(&tail[0]) && module_name_ok(tail[0]);
    if of_module {
        tail = &tail[1..];
    }
    if tail.first() == Some(&"hard") {
        if !TIERED_ROLES.contains(&role) {
            return None; // 티어가 없는 역할의 hard 칸은 어디서도 읽히지 않는다.
        }
        tail = &tail[1..];
    }
    if tail.first() == Some(&"fallback") && !of_module {
        tail = &tail[1..];
    }
    (tail.len() == 1 && ROLE_SUFFIXES.contains(&tail[0])).then_some(DELEGATE_ROLE_PATTERN)
}

/// `_harness_suffixes(name)` — 그 도구에서 실제로 읽히는 접미. 모델 칸은 렌더 표에 그 도구 키가 있을 때만, 사용 한도 칸은 `pm` 이 그 도구의 압축
/// 지점을 정할 때만 있다.
pub fn harness_suffixes(name: &str) -> Vec<&'static str> {
    let rendered = format!("harness.{name}.{RENDERED_HARNESS_SUFFIX}");
    HARNESS_SUFFIXES
        .iter()
        .copied()
        .filter(|suffix| match *suffix {
            RENDERED_HARNESS_SUFFIX => OPERATIONAL_CONF_KEYS.iter().any(|(_, key)| *key == rendered),
            WINDOW_HARNESS_SUFFIX => name.parse::<CtxHarness>().is_ok(),
            _ => true,
        })
        .collect()
}

impl ConfResult {
    /// Python `ConfResult.unknown`(읽을 때 계산하는 속성).
    pub fn unknown(&self) -> Vec<String> {
        unknown_keys(&self.values)
    }
}

/// `str.splitlines(keepends=True)` 한 줄의 끝 표기(없으면 빈 글). `set_conf_keys`(D11)와 `areas_rules::areas_set_cell_text`(D12)가
/// 함께 쓴다.
pub(crate) fn line_ending(line: &str) -> &str {
    if line.ends_with("\r\n") {
        return &line[line.len() - 2..];
    }
    match line.chars().next_back() {
        Some(last) if py_splitlines(&line[line.len() - last.len_utf8()..], false) == [""] => &line[line.len() - last.len_utf8()..],
        _ => "",
    }
}

/// `_set_conf_keys(text, updates)` — 지정 키를 유일한 한 줄로 정규화한다(값 None 은 그 키의 활성 줄을 지운다).
///
/// 첫 활성 줄 자리에 `키=값` 을 쓰고 뒤의 활성 중복은 지운다. 없으면 끝에 `updates` 순서로 더한다(원문에 `\r\n` 이 있으면
/// `\r\n`, 아니면 `\n`). 바꾼 줄은 원래 줄 끝을 둔다(Python 판은 `\r\n`·`\n` 밖의 줄 끝을 버려 다음 줄이 값에 붙는다, D11).
/// `updates` 의 키는 서로 다르다(Python dict).
pub fn set_conf_keys(text: &str, updates: &[(&str, Option<&str>)]) -> String {
    let mut remaining: Vec<(&str, &str)> =
        updates.iter().filter_map(|(key, value)| value.map(|value| (*key, value))).collect();
    let default_newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out: Vec<String> = Vec::new();
    for line in py_splitlines(text, true) {
        let stripped = py_lstrip(line);
        if !stripped.starts_with('#') && stripped.contains('=') {
            let key = py_strip(stripped.split_once('=').expect("= 가 있다").0);
            if updates.iter().any(|(name, _)| *name == key) {
                if let Some(index) = remaining.iter().position(|(name, _)| *name == key) {
                    let (_, value) = remaining.remove(index);
                    out.push(format!("{key}={value}{}", line_ending(line)));
                }
                continue;
            }
        }
        out.push(line.to_string());
    }
    if !remaining.is_empty() {
        if let Some(last) = out.last_mut().filter(|last| !last.ends_with('\n')) {
            last.push_str(default_newline);
        }
        for (key, value) in updates {
            if let Some(value) = value.filter(|_| remaining.iter().any(|(name, _)| name == key)) {
                out.push(format!("{key}={value}{default_newline}"));
            }
        }
    }
    out.concat()
}

#[cfg(test)]
mod key_table_tests {
    use super::*;

    const CTX_KEYS: [&str; 3] = ["ctx.checkpoint_at_pct", "ctx.precompact_at_pct", "ctx.compact_at_pct"];

    /// 모듈마다의 구현 값과 `qa` 의 값. 하나라도 적은 모듈은 그 묶음을 통째로 쓴다.
    #[test]
    fn module_and_qa_keys() {
        for known in ["delegate.developer.order.harness", "delegate.developer.web-admin.hard.model", "delegate.qa.reasoning", "delegate.developer.hard.model", "delegate.developer.fallback.model"] {
            assert_eq!(pattern_for(known), Some(DELEGATE_ROLE_PATTERN), "{known}");
        }
        for unknown in ["delegate.developer.x-hard.model", "delegate.qa.hard.model", "delegate.architect.order.model", "delegate.developer.order.fallback.model", "delegate.developer.order", "delegate.developer.Order.model"] {
            assert_eq!(pattern_for(unknown), None, "{unknown}");
        }
        let conf = parse("delegate.developer.order.model=opus\ndelegate.developer.pay.harness=\n");
        assert_eq!(developer_unit(&conf, Some("order"), false), "developer.order");
        for (module, hard) in [(Some("order"), true), (Some("pay"), false), (Some("web"), false), (None, false)] {
            assert_eq!(developer_unit(&conf, module, hard), "developer", "{module:?} {hard}");
        }
    }

    /// P4 와 표의 생성자 규칙, ctx 기본값, `unknown()`, D11 줄 끝을 한 번에 본다(계약 시험 한 행).
    #[test]
    fn key_table_rules_and_set_conf_keys_line_endings() {
        // P4: `runtime.py` 는 표에 없고 필수 키가 없다(Python 판은 `("runtime.py",)`, 바꿔 옮긴 시험).
        assert!(!is_known_key("runtime.py") && key_spec("runtime.py").is_none());
        assert!(required_keys().is_empty());
        assert!(missing_required(&[]).is_empty());
        assert!(key_spec("test.cmd").is_none());
        // 키 표 rev 행은 없다(v2 는 판 고정 파일이 판을 정한다).
        assert!(key_spec("upstream.rev").is_none() && key_spec("upstream.seen_rev").is_none());
        for optional in ["delegate.developer.model", "delegate.developer.harness", "additional_reviewer.harness", "project.name"] {
            assert!(!key_spec(optional).expect(optional).required, "{optional}");
        }
        assert_eq!(KEY_REGISTRY.len(), 23);
        // Python `KeySpec` 생성자 규칙: 기본값이 없으면 `unset` 이 있다(패턴 멤버 포함).
        let members = ["harness.claude.idle_timeout", "harness.opencode.pro_model", "harness.codex.ctx_window_tokens",
            "delegate.developer.hard.fallback.model", "delegate.architect.reasoning", "delegate.model_alias.x", "test.linux.cmd"];
        for (key, spec) in KEY_REGISTRY.iter().chain(PATTERN_REGISTRY).map(|(k, s)| (k.to_string(), *s))
            .chain(members.iter().map(|k| (k.to_string(), key_spec(k).expect(k))))
        {
            assert!(spec.default.is_some() || spec.unset.is_some(), "{key}");
        }
        // ctx 기본값은 정수 표기 그대로이고 0 < 중간 기록 < 압축 임박 < 압축 < 100 이다(test_ctx_default_mirror 옮김).
        let ctx: Vec<u32> = CTX_KEYS.iter().map(|key| default_for(key).unwrap().parse::<u32>().unwrap()).collect();
        for (key, value) in CTX_KEYS.iter().zip(&ctx) {
            assert_eq!(value.to_string(), default_for(key).unwrap());
        }
        assert!(0 < ctx[0] && ctx[0] < ctx[1] && ctx[1] < ctx[2] && ctx[2] < 100, "{ctx:?}");
        // `unknown()` 은 `unknown_keys(values)` 와 같다. 기존 홈의 `runtime.py` 줄과 v1.10 구표기 키(`user`, `ctx_window_tokens_claude`,
        // `upstream_rev`)는 모르는 키다(D10, 다른 동작 D3).
        let values = parse("runtime.py=python3\nqa.platforms=linux\ntest.linux.cmd=x\ntest.win.cmd=y\nuser=me\nzz=1\nctx_window_tokens_claude=1\nupstream_rev=a\n");
        let result = ConfResult { values: values.clone(), path: None };
        assert_eq!(result.unknown(), unknown_keys(&values));
        assert_eq!(result.unknown(), ["runtime.py", "test.win.cmd", "user", "zz", "ctx_window_tokens_claude", "upstream_rev"]);
        // D11: 바꾼 줄은 원래 줄 끝을 둔다(Python 판은 `a=Xb=2\n`).
        for ending in ["\r", "\x0b", "\u{85}", "\u{2028}"] {
            let text = format!("a=1{ending}b=2\n");
            assert_eq!(set_conf_keys(&text, &[("a", Some("X"))]), format!("a=X{ending}b=2\n"), "{ending:?}");
        }
        assert_eq!(set_conf_keys("a=1\r\nb=2", &[("a", Some("X")), ("c", Some("3"))]), "a=X\r\nb=2\r\nc=3\r\n");
        assert_eq!(set_conf_keys("a=1\na=2\nb=3\n", &[("a", None)]), "b=3\n");
    }

}

