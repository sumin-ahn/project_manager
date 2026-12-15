//! 추가 리뷰어 대상과 설정 값 (Python `infra/reviewer_target.py` 의 R4-07 몫): 대상 tuple 해소, 실행 직전 추론 강도 확인, 검토 경로
//! 설정, 예산 노브 셋, raw 머리, 해소 tuple 글.
//!
//! 대상은 늘 구조화 tuple(harness·model 필수)이고 argv 는 R4-05 계약 함수(`build_*_argv`)만 만든다. 옮기지 않은 것: 자유 문자열 명령의
//! 나누기·이름 정규화·진행 신호 추론(C5), `LocalConfDivergence` 묶음과 `reviewer_profile_config`(C2, PM 판단 P2). 깨진 노브 값은
//! 기본값으로 읽지 않고 엔진 오류다(다른 동작 D4).

use crate::ctx::Ctx;
use crate::harness::contract::{
    build_claude_argv, build_codex_argv, build_opencode_argv, normalize_reasoning, validate_harness, validate_reasoning, HarnessContractError,
    ListingCtx, ListingError,
};
use crate::harness::delegate_env::child_env;
use pm_core::conf_schema;
use pm_core::delegate_errors::ReviewerTargetError;
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::reviewer_budget::{ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY, ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY, REVIEW_ROUNDS_MAX_KEY};
use pm_core::reviewer_result::{
    conf_default_int, knob_raw, ADDITIONAL_REVIEWER_HARNESS_KEY, ADDITIONAL_REVIEWER_KEYS, ADDITIONAL_REVIEWER_MODEL_KEY,
    ADDITIONAL_REVIEWER_REASONING_KEY, RESERVED_MODEL_VALUES, REVIEWER_PROMPT_FILE_PLACEHOLDER, REVIEWER_ROLE, REVIEWER_SOURCE_STRUCTURED,
};
use pm_core::shell_render::shlex_join;
use pm_pycompat::pyfmt::{py_int, py_repr_str, py_strip};
use pm_pycompat::pyyaml::py_float_repr;
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

/// 검토 경로 설정 키.
const ADDITIONAL_REVIEWER_PATHS_KEY: &str = "additional_reviewer.paths";
/// 계약 오류를 대상 거절 글로 감싸는 머리.
const PROFILE_VALUE_ERROR_HEAD: &str = "추가 리뷰어 프로필 값 오류 — ";

/// 이번 실행이 부를 추가 리뷰어 — 명령 글·raw 머리·기록 행이 같은 값을 쓴다. `resolve_reviewer_target` 만 만든다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewerTarget {
    pub harness: String,
    pub model: String,
    pub reasoning: Option<String>,
}

impl ReviewerTarget {
    /// 시간 프로필·raw 파일 이름·요약이 함께 쓰는 이름 — 하네스 이름이다(Python `reviewer_name(command)` 의 구조화 argv 값).
    pub fn name(&self) -> &str {
        &self.harness
    }

    /// 출처 — 구조화 tuple 하나뿐이다.
    pub fn source(&self) -> &'static str {
        REVIEWER_SOURCE_STRUCTURED
    }

    /// 실제 argv(역할 `code-reviewer` 고정). opencode 는 `prompt_file` 을 `--file` 로 싣는다.
    pub fn argv(&self, prompt_file: &str) -> Result<Vec<String>, HarnessContractError> {
        let reasoning = self.reasoning.as_deref();
        match validate_harness(&self.harness)? {
            "codex" => build_codex_argv(&self.model, reasoning, REVIEWER_ROLE, None, None),
            "claude" => build_claude_argv(&self.model, reasoning, REVIEWER_ROLE, None),
            _ => build_opencode_argv(&self.model, reasoning, REVIEWER_ROLE, prompt_file),
        }
    }

    /// 명령 글 — opencode 파일 자리는 `<prompt-file>` 이다(dry-run·provenance·raw 머리가 같은 글).
    pub fn command(&self) -> String {
        let argv = self.argv(REVIEWER_PROMPT_FILE_PLACEHOLDER).expect("resolve_reviewer_target 이 argv 조립을 확인한 대상이다");
        let tokens: Vec<&str> = argv.iter().map(String::as_str).collect();
        shlex_join(&tokens)
    }

    /// 해소 tuple 꼬리 `source=…, harness=…, model=…, reasoning=…`(추론 값이 없으면 `None`).
    pub fn profile_tail(&self) -> String {
        format!(
            "source={}, harness={}, model={}, reasoning={}",
            self.source(),
            self.harness,
            self.model,
            self.reasoning.as_deref().unwrap_or("None")
        )
    }
}

fn wrapped(error: impl std::fmt::Display) -> ReviewerTargetError {
    ReviewerTargetError::new(format!("{PROFILE_VALUE_ERROR_HEAD}{error}"))
}

/// `resolve_reviewer_target(conf)` — `additional_reviewer.{harness,model,reasoning}` 를 원자로 해소한다. 판정 순서: 키가 하나도 없음 →
/// harness·model 빈 값(선언 판정은 키 존재) → 예약 모델 → 지원 하네스 → argv 조립. 부작용이 없다.
pub fn resolve_reviewer_target(conf: &[(String, String)]) -> Result<ReviewerTarget, ReviewerTargetError> {
    let present = ADDITIONAL_REVIEWER_KEYS.iter().any(|key| conf_schema::get(conf, key).is_some());
    let declared = |key: &str| py_strip(conf_schema::get(conf, key).unwrap_or_default()).to_string();
    if !present {
        return Err(ReviewerTargetError::new(format!(
            "추가 리뷰어 대상이 없습니다 — local.conf 에 `{ADDITIONAL_REVIEWER_HARNESS_KEY}`·`{ADDITIONAL_REVIEWER_MODEL_KEY}` 를 설정하세요(선택: \
             `{ADDITIONAL_REVIEWER_REASONING_KEY}`). 엔진 기본 커맨드로 조용히 나가지 않습니다 — 모델을 고정하지 않은 실행은 '어느 모델이 \
             판정했는가'를 사후에 확정할 수 없습니다."
        )));
    }
    let harness = declared(ADDITIONAL_REVIEWER_HARNESS_KEY);
    let model = declared(ADDITIONAL_REVIEWER_MODEL_KEY);
    if harness.is_empty() || model.is_empty() {
        let missing: Vec<&str> = [(ADDITIONAL_REVIEWER_HARNESS_KEY, &harness), (ADDITIONAL_REVIEWER_MODEL_KEY, &model)]
            .iter()
            .filter(|(_, value)| value.is_empty())
            .map(|(key, _)| *key)
            .collect();
        return Err(ReviewerTargetError::new(format!(
            "추가 리뷰어 프로필이 불완전합니다({} 부재/빈 값) — harness/model 은 동반 필수인 원자 tuple 입니다. 부분 설정으로 조용한 기본값을 \
             쓰지 않습니다. local.conf 에 `{ADDITIONAL_REVIEWER_HARNESS_KEY}`·`{ADDITIONAL_REVIEWER_MODEL_KEY}` 를 함께 설정하세요(선택: \
             `{ADDITIONAL_REVIEWER_REASONING_KEY}`).",
            missing.join(", ")
        )));
    }
    if RESERVED_MODEL_VALUES.contains(&model.to_lowercase().as_str()) {
        return Err(ReviewerTargetError::new(format!(
            "`{ADDITIONAL_REVIEWER_MODEL_KEY}={model}` 은 예약 sentinel 입니다 — 엔진이 '모델 미고정'을 표시하는 낱말이라(예약: {}) 구조화 \
             프로필의 모델 값이 될 수 없습니다. 구조화 프로필은 정의상 모델을 고정한 tuple 인데 이 값을 받으면 raw 출력 기록·raw 헤더·stderr \
             provenance 가 legacy 미고정 실행과 구분되지 않아 '어느 모델이 이 판정을 냈는가'를 사후에 확정할 수 없습니다.\n  · 실제 모델 \
             이름을 적으세요(예: `{ADDITIONAL_REVIEWER_MODEL_KEY}=gpt-5.6-sol`).\n  · 모델 미고정 실행 경로는 폐지됐습니다 — 실행하려면 \
             모델을 고정해야 합니다.",
            RESERVED_MODEL_VALUES.join(", ")
        )));
    }
    validate_harness(&harness).map_err(wrapped)?;
    let reasoning = normalize_reasoning(Some(&declared(ADDITIONAL_REVIEWER_REASONING_KEY))).map(str::to_string);
    let target = ReviewerTarget { harness, model, reasoning };
    target.argv(REVIEWER_PROMPT_FILE_PLACEHOLDER).map_err(wrapped)?;
    Ok(target)
}

/// `check_reviewer_reasoning(target, cwd=)` — 실행 직전 확인. 추론 값이 그 하네스·모델의 허용집합 밖이면 거절(안쪽 값)이다. 허용집합은
/// 실행과 같은 작업 폴더·자식 환경으로 푼다(opencode 는 모델 목록 조회). 추론 값이 없으면 조회하지 않는다. 자식 환경 정제 실패와 조회의
/// 그 밖의 실패는 엔진 오류다.
pub fn check_reviewer_reasoning(ctx: &Ctx, target: &ReviewerTarget, cwd: &Path, listing: &ListingCtx)
    -> Result<Result<(), ReviewerTargetError>, EngineError> {
    if target.reasoning.is_none() {
        return Ok(Ok(()));
    }
    let env = child_env(Os::CURRENT, &target.harness, ctx.env, ctx.cwd)?.map_err(EngineError::from)?;
    match validate_reasoning(&target.harness, target.reasoning.as_deref(), Some(&target.model), cwd, &env, listing) {
        Ok(_) => Ok(Ok(())),
        Err(ListingError::Contract(error)) => Ok(Err(wrapped(error))),
        Err(ListingError::Engine(error)) => Err(error),
    }
}

/// `_configured_paths(conf)` — 검토 경로. 선언이 없으면 등록부 기본값을 같은 문법(`[,\s]+`)으로 나눈다.
pub fn configured_paths(conf: &[(String, String)]) -> Vec<String> {
    static SEPARATOR: OnceLock<Regex> = OnceLock::new();
    let declared = py_strip(conf_schema::get(conf, ADDITIONAL_REVIEWER_PATHS_KEY).unwrap_or_default());
    let raw = if declared.is_empty() { conf_schema::default_for(ADDITIONAL_REVIEWER_PATHS_KEY).expect("등록부의 검토 경로 기본값") } else { declared };
    SEPARATOR.get_or_init(|| Regex::new(r"[,\s]+").unwrap()).split(raw).filter(|part| !part.is_empty()).map(str::to_string).collect()
}

/// 예산 노브 하나 — 비면 등록부 기본값, 0 이상의 정수가 아니면 엔진 오류(D4).
fn knob(conf: &[(String, String)], key: &str) -> Result<u64, EngineError> {
    let raw = knob_raw(conf, key);
    if raw.is_empty() {
        return conf_default_int(key);
    }
    py_int(&raw).and_then(|value| u64::try_from(value).ok()).ok_or_else(|| {
        EngineError::new("ValueError", format!("local.conf {key}={} 은 0 이상의 정수가 아니다 — 고치거나 지운 뒤 다시 실행한다", py_repr_str(&raw)))
    })
}

/// `_incomplete_round_limit(conf)` — 판정 없는 호출의 재시도 상한.
pub fn incomplete_round_limit(conf: &[(String, String)]) -> Result<u64, EngineError> {
    knob(conf, ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY)
}

/// `_session_budget(conf)` — 세션 호출 예산 총 라운드.
pub fn session_budget(conf: &[(String, String)]) -> Result<u64, EngineError> {
    knob(conf, ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY)
}

/// `_review_rounds_max(conf)` — 마무리 조건 라운드 상한.
pub fn review_rounds_max(conf: &[(String, String)]) -> Result<u64, EngineError> {
    knob(conf, REVIEW_ROUNDS_MAX_KEY)
}

/// `_review_raw_content(content, local_conf_path, resolved_profile, target)` — raw 감사 머리 + 빈 줄 + 본문.
pub fn review_raw_content(content: &str, local_conf_path: Option<&Path>, resolved_profile: Option<&str>, target: &ReviewerTarget) -> String {
    let mut header = vec!["# additional_reviewer raw 출력 (감사)".to_string()];
    if let Some(path) = local_conf_path {
        header.push(format!("# local_conf: {}", crate::paths::display(path)));
    }
    if let Some(profile) = resolved_profile {
        header.push(format!("# resolved_profile: {profile}"));
    }
    header.push(format!("# reviewer_source: {}", target.source()));
    header.push(format!("# harness: {}", target.harness));
    header.push(format!("# model: {}", target.model));
    header.push(format!("# reasoning: {}", target.reasoning.as_deref().unwrap_or("None")));
    header.push(format!("# command: {}", target.command()));
    header.push(String::new());
    header.push(content.to_string());
    header.join("\n")
}

/// `resolved_reviewer_profile(target, timeout, idle_timeout)` — stderr·dry-run·raw 가 함께 쓰는 해소 tuple 글. 값이 없으면 `None`, 무진행
/// 상한은 Python float 표기다.
pub fn resolved_reviewer_profile(target: &ReviewerTarget, timeout: Option<u64>, idle_timeout: Option<f64>) -> String {
    format!(
        "(reviewer_cmd={}, wall_timeout_sec={}, idle_timeout_sec={}, {})",
        target.command(),
        timeout.map_or("None".to_string(), |value| value.to_string()),
        idle_timeout.map_or("None".to_string(), py_float_repr),
        target.profile_tail()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::contract::{ModelListings, CLAUDE_TOOLS_REVIEWER, OPENCODE_ATTACHED_MSG};
    use crate::harness::delegate_fixture::{FakeClock, Fixture};
    use crate::git::scripted::ScriptedGit;
    use pm_core::conf_schema::REASONING_ALLOWED;
    use std::cell::RefCell;
    use std::sync::Arc;

    fn conf(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn target(harness: &str, model: &str, reasoning: Option<&str>) -> Result<ReviewerTarget, ReviewerTargetError> {
        let mut pairs = vec![(ADDITIONAL_REVIEWER_HARNESS_KEY, harness), (ADDITIONAL_REVIEWER_MODEL_KEY, model)];
        if let Some(value) = reasoning {
            pairs.push((ADDITIONAL_REVIEWER_REASONING_KEY, value));
        }
        resolve_reviewer_target(&conf(&pairs))
    }

    fn message(result: Result<ReviewerTarget, ReviewerTargetError>) -> String {
        result.unwrap_err().to_string()
    }

    /// 판정 함수를 돌릴 꾸러미(모델 목록 조회는 이 시험에서 실행 파일을 띄우지 않는다: 정적 표 하네스만 쓴다).
    fn check(fixture: &Fixture, target: &ReviewerTarget) -> Result<Result<(), ReviewerTargetError>, EngineError> {
        let git = ScriptedGit::new();
        let ctx = fixture.ctx(&git);
        let mut listings = ModelListings::new();
        let listing =
            ListingCtx { listings: RefCell::new(&mut listings), env: &fixture.env, base: fixture.root(), clock: Arc::new(FakeClock::default()), interrupt: None };
        check_reviewer_reasoning(&ctx, target, fixture.root(), &listing)
    }

    /// Python `test_no_structured_key_fails_loud_instead_of_a_default_command` — 키가 하나도 없으면 대상이 없다(옛 통짜 키도 값을 대지 않는다).
    #[test]
    fn no_structured_key_fails_loud_instead_of_a_default_command() {
        let text = resolve_reviewer_target(&[]).unwrap_err().to_string();
        assert!(text.starts_with("추가 리뷰어 대상이 없습니다 — local.conf 에 "), "{text}");
        assert!(text.contains(ADDITIONAL_REVIEWER_HARNESS_KEY) && text.contains(ADDITIONAL_REVIEWER_MODEL_KEY));
        assert!(resolve_reviewer_target(&conf(&[("reviewer_cmd", "codex exec -m m1")])).is_err());
    }

    /// Python `test_blank_declared_key_never_falls_back_to_legacy`(4) — 선언 판정은 키 존재다.
    #[test]
    fn blank_declared_key_never_falls_back_to_legacy() {
        for declared in [
            conf(&[(ADDITIONAL_REVIEWER_HARNESS_KEY, "")]),
            conf(&[(ADDITIONAL_REVIEWER_MODEL_KEY, "")]),
            conf(&[(ADDITIONAL_REVIEWER_REASONING_KEY, "")]),
            conf(&[(ADDITIONAL_REVIEWER_HARNESS_KEY, ""), (ADDITIONAL_REVIEWER_MODEL_KEY, "")]),
        ] {
            assert!(message(resolve_reviewer_target(&declared)).contains("불완전"), "{declared:?}");
        }
    }

    /// Python `test_partial_tuple_names_the_missing_key`(2).
    #[test]
    fn partial_tuple_names_the_missing_key() {
        for (missing, harness, model) in [(ADDITIONAL_REVIEWER_HARNESS_KEY, "", "gpt-5.6-sol"), (ADDITIONAL_REVIEWER_MODEL_KEY, "codex", "")] {
            let text = message(target(harness, model, None));
            assert!(text.contains(&format!("({missing} 부재/빈 값)")), "{text}");
            assert!(text.contains(ADDITIONAL_REVIEWER_REASONING_KEY));
        }
        let both = message(resolve_reviewer_target(&conf(&[(ADDITIONAL_REVIEWER_HARNESS_KEY, " "), (ADDITIONAL_REVIEWER_MODEL_KEY, "")])));
        assert!(both.contains("(additional_reviewer.harness, additional_reviewer.model 부재/빈 값)"), "{both}");
    }

    /// Python `test_reserved_sentinel_model_is_not_a_pinned_model`(5).
    #[test]
    fn reserved_sentinel_model_is_not_a_pinned_model() {
        for model in ["default", "unpinned-model", "DEFAULT", "Unpinned-Model", " default "] {
            let text = message(target("codex", model, None));
            assert!(text.contains("예약 sentinel") && text.contains(ADDITIONAL_REVIEWER_MODEL_KEY), "{text}");
            assert!(text.contains("미고정 실행 경로는 폐지") && text.contains("(예약: default, unpinned-model)"), "{text}");
            assert!(text.starts_with(&format!("`{ADDITIONAL_REVIEWER_MODEL_KEY}={}` 은", model.trim())), "{text}");
        }
        assert_eq!(RESERVED_MODEL_VALUES, ["default", "unpinned-model"]);
    }

    /// Python `test_legitimate_model_names_are_not_swept_up_by_the_reserved_check`(6).
    #[test]
    fn legitimate_model_names_are_not_swept_up_by_the_reserved_check() {
        for model in ["gpt-5.6-sol", "claude-opus-5", "zai/glm-4.6", "default-v2", "gpt-5-default", "unpinned-model-x"] {
            let resolved = target("codex", model, None).unwrap();
            assert_eq!(resolved.model, model);
            let argv = resolved.argv(REVIEWER_PROMPT_FILE_PLACEHOLDER).unwrap();
            assert_eq!(argv[argv.iter().position(|token| token == "-m").unwrap() + 1], model);
        }
    }

    /// Python `test_structured_argv_pins_model_and_reasoning`(3) — 세 하네스 모두 모델·추론 강도를 argv 에 적고 명령 글은 그 argv 의 글이다.
    #[test]
    fn structured_argv_pins_model_and_reasoning() {
        let cases: [(&str, &str, &str, Vec<&str>); 3] = [
            ("codex", "gpt-5.6-sol", "max", vec![
                "codex", "-a", "never", "-s", "read-only", "-c", "sandbox_workspace_write.network_access=true", "-c", "model_reasoning_effort=max",
                "exec", "--json", "--skip-git-repo-check", "-m", "gpt-5.6-sol",
            ]),
            ("claude", "claude-opus-5", "high", vec![
                "claude", "-p", "--output-format", "stream-json", "--verbose", "--model", "claude-opus-5", "--tools", CLAUDE_TOOLS_REVIEWER,
                "--effort", "high",
            ]),
            ("opencode", "zai/glm-4.6", "medium", vec![
                "opencode", "run", OPENCODE_ATTACHED_MSG, "--file", "<prompt-file>", "--agent", "code-reviewer", "--format", "json", "--standalone",
                "-m", "zai/glm-4.6#medium",
            ]),
        ];
        for (harness, model, reasoning, expected) in cases {
            let resolved = target(harness, model, Some(reasoning)).unwrap();
            assert_eq!(resolved.argv(REVIEWER_PROMPT_FILE_PLACEHOLDER).unwrap(), expected, "{harness}");
            assert_eq!(resolved.command(), shlex_join(&expected), "{harness}");
        }
        assert_eq!(
            target("opencode", "zai/glm-4.6", Some("medium")).unwrap().command(),
            "opencode run '첨부된 프롬프트 파일(--file)의 지시를 그대로 수행하라.' --file '<prompt-file>' --agent code-reviewer --format json --standalone -m 'zai/glm-4.6#medium'"
        );
    }

    /// Python `test_reviewer_role_cannot_be_overridden_by_config`(3).
    #[test]
    fn reviewer_role_cannot_be_overridden_by_config() {
        assert_eq!(REVIEWER_ROLE, "code-reviewer");
        let cases: [(&str, &[&str], &[&str]); 3] = [
            ("codex", &["workspace-write"], &["-a", "never", "-s", "read-only"]),
            ("claude", &["Write", "Edit", "--permission-mode", "acceptEdits"], &["--tools", "Read,Glob,Grep,Bash"]),
            ("opencode", &["build", "plan"], &["--agent", "code-reviewer"]),
        ];
        for (harness, forbidden, required) in cases {
            let resolved = resolve_reviewer_target(&conf(&[
                (ADDITIONAL_REVIEWER_HARNESS_KEY, harness),
                (ADDITIONAL_REVIEWER_MODEL_KEY, "m"),
                ("additional_reviewer.role", "developer"),
                ("additional_reviewer.permission-mode", "acceptEdits"),
            ]))
            .unwrap();
            let argv = resolved.argv(REVIEWER_PROMPT_FILE_PLACEHOLDER).unwrap();
            for token in forbidden {
                assert!(!argv.iter().any(|item| item == token), "{harness} {token}");
            }
            for token in required {
                assert!(argv.iter().any(|item| item == token), "{harness} {token}");
            }
        }
    }

    /// Python `test_reasoning_is_optional_and_validated` 와 `test_codex_max_reasoning_is_available_to_the_reviewer_profile`.
    #[test]
    fn reasoning_is_optional_and_codex_max_is_allowed() {
        let without = target("codex", "m", None).unwrap();
        assert_eq!(without.reasoning, None);
        assert!(!without.command().contains("model_reasoning_effort"));
        assert_eq!(target("codex", "m", Some("  ")).unwrap().reasoning, None);
        let valid = target("codex", "m", Some("max")).unwrap();
        assert_eq!(valid.reasoning.as_deref(), Some("max"));
        assert!(valid.command().contains("-c model_reasoning_effort=max exec "));
        let codex = REASONING_ALLOWED.iter().find(|(name, _)| *name == "codex").unwrap().1;
        assert_eq!(codex, ["low", "medium", "high", "xhigh", "max"]);
        let fixture = Fixture::new();
        check(&fixture, &valid).unwrap().unwrap();
        check(&fixture, &without).unwrap().unwrap();
    }

    /// Python `test_record_model_is_the_explicit_tuple_value` — 모델 값은 명시 tuple 값 하나에서 나온다.
    #[test]
    fn record_model_is_the_explicit_tuple_value() {
        let resolved = target("codex", "gpt-5.6-sol", None).unwrap();
        assert_eq!(resolved.model, "gpt-5.6-sol");
        assert_eq!(resolved.name(), "codex");
        assert_eq!(resolved.profile_tail(), "source=structured, harness=codex, model=gpt-5.6-sol, reasoning=None");
        assert!(review_raw_content("본문", None, None, &resolved).contains("# model: gpt-5.6-sol"));
    }

    /// Python `test_unsupported_harness_or_reasoning_is_fail_loud`(3, 바꿔 옮김: 모델 목록 조회 없는 꾸러미) 와
    /// `test_delegate_and_reviewer_reject_the_same_misconfiguration_wording`(바꿔 옮김) — 거절 글은 계약 글을 그대로 감싼다.
    #[test]
    fn unsupported_harness_or_reasoning_wraps_the_contract_wording() {
        let fixture = Fixture::new();
        let unknown = message(target("gemini", "m", None));
        assert_eq!(unknown, format!("{PROFILE_VALUE_ERROR_HEAD}{}", validate_harness("gemini").unwrap_err()));
        assert!(unknown.contains("미지원 harness 'gemini' — 지원: claude, codex, opencode."), "{unknown}");
        for (harness, reasoning) in [("codex", "ultra"), ("claude", "minimal")] {
            let resolved = target(harness, "m", Some(reasoning)).unwrap();
            let text = check(&fixture, &resolved).unwrap().unwrap_err().to_string();
            assert!(text.starts_with(PROFILE_VALUE_ERROR_HEAD) && text.contains("허용집합"), "{text}");
            let git = ScriptedGit::new();
            let ctx = fixture.ctx(&git);
            let mut listings = ModelListings::new();
            let listing =
                ListingCtx { listings: RefCell::new(&mut listings), env: &fixture.env, base: fixture.root(), clock: Arc::new(FakeClock::default()), interrupt: None };
            let delegate = crate::delegate_config::validate_reasoning(&ctx, harness, Some(reasoning), "m", fixture.root(), &listing).unwrap().unwrap_err();
            assert!(text.contains(delegate.message()), "{text}");
        }
    }

    /// Python `test_opencode_reviewer_reasoning_checked_before_call`(바꿔 옮김: 가짜 `opencode` 목록 조회) — opencode 추론 값은 그 모델의
    /// variants 를 조회해 호출 전에 확인한다. variants 없는 모델의 추론 값은 거절이고, 추론 값이 없거나 허용 값이면 통과다.
    #[cfg(unix)]
    #[test]
    fn opencode_reviewer_reasoning_checked_before_call() {
        let fixture = Fixture::new();
        let bin = fixture.dir.path().join("fakebin");
        std::fs::create_dir_all(&bin).unwrap();
        let listing = r#"{"location": {"directory": "."}, "data": [{"id": "glm-5.2:cloud", "providerID": "ollama", "variants": [], "limit": {"context": 200000, "output": 32000}}, {"id": "ornith1.5:35b-a3b", "providerID": "ollama", "variants": [{"id": "low"}, {"id": "medium"}, {"id": "high"}], "limit": {"context": 200000, "output": 32000}}]}"#;
        std::fs::write(bin.join("listing.txt"), listing).unwrap();
        let script = format!("#!/bin/sh\nif [ \"$*\" = \"api GET /api/model --standalone\" ]; then cat '{}'; exit 0; fi\nexit 2\n", bin.join("listing.txt").display());
        crate::fake_exec::write_executable(&bin.join("opencode"), &script);
        let env = crate::env::Env::from_pairs(vec![("PATH".to_string(), format!("{}:/usr/bin:/bin", bin.display()))]);
        let git = ScriptedGit::new();
        let ctx = Ctx { env: &env, ..fixture.ctx(&git) };
        let mut listings = ModelListings::new();
        let listing_ctx =
            ListingCtx { listings: RefCell::new(&mut listings), env: &env, base: fixture.root(), clock: Arc::new(crate::process::SystemClock), interrupt: None };
        let check = |model: &str, reasoning: Option<&str>| check_reviewer_reasoning(&ctx, &target("opencode", model, reasoning).unwrap(), fixture.root(), &listing_ctx).unwrap();
        let refused = check("ollama/glm-5.2:cloud", Some("high")).unwrap_err().to_string();
        assert!(refused.contains("ollama/glm-5.2:cloud") && refused.contains("허용집합 (없음)"), "{refused}");
        check("ollama/glm-5.2:cloud", None).unwrap();
        check("ollama/ornith1.5:35b-a3b", Some("high")).unwrap();
    }

    /// Python `test_session_budget_default`·`test_session_budget_knob_override`·`test_rounds_max_default_and_knob`(옮김)과
    /// `test_empty_knob_value_is_unset`(옮김) — 빈 값은 설정 안 함.
    #[test]
    fn knob_defaults_and_overrides() {
        assert_eq!(session_budget(&[]).unwrap(), 24);
        assert_eq!(session_budget(&conf(&[(ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY, "5")])).unwrap(), 5);
        assert_eq!(session_budget(&conf(&[(ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY, "0")])).unwrap(), 0);
        assert_eq!(review_rounds_max(&[]).unwrap(), 2);
        assert_eq!(review_rounds_max(&conf(&[(REVIEW_ROUNDS_MAX_KEY, "7")])).unwrap(), 7);
        assert_eq!(incomplete_round_limit(&[]).unwrap(), 2);
        assert_eq!(incomplete_round_limit(&conf(&[(ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY, " 3 ")])).unwrap(), 3);
        for key in [ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY, REVIEW_ROUNDS_MAX_KEY, ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY] {
            let blank = conf(&[(key, "  ")]);
            assert_eq!(knob(&blank, key).unwrap(), conf_default_int(key).unwrap(), "{key}");
        }
    }

    /// D4: Python `test_session_budget_garbage_and_negative_fall_back`·`test_rounds_max_garbage_and_negative_fall_back`·
    /// `test_broken_knob_value_falls_to_the_engine_default`(3, 바꿔 옮김) — 깨진 값은 기본값 대신 엔진 오류다.
    #[test]
    fn broken_knob_values_are_engine_errors() {
        for key in [ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY, REVIEW_ROUNDS_MAX_KEY, ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY] {
            for raw in ["many", "-1", "2.5"] {
                let error = knob(&conf(&[(key, raw)]), key).unwrap_err();
                assert_eq!(error.kind, "ValueError");
                assert_eq!(error.detail, format!("local.conf {key}='{raw}' 은 0 이상의 정수가 아니다 — 고치거나 지운 뒤 다시 실행한다"));
            }
        }
        assert!(session_budget(&conf(&[(ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY, "x")])).is_err());
        assert!(review_rounds_max(&conf(&[(REVIEW_ROUNDS_MAX_KEY, "-3")])).is_err());
        assert!(incomplete_round_limit(&conf(&[(ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY, "x")])).is_err());
    }

    /// 검토 경로 — 선언 값의 쉼표·공백 나누기와 등록부 기본값.
    #[test]
    fn configured_paths_split_declared_or_default() {
        assert_eq!(configured_paths(&[]), ["src/", "tests/", "scripts/", ".project_manager/tools/"]);
        assert_eq!(configured_paths(&conf(&[(ADDITIONAL_REVIEWER_PATHS_KEY, " a, b\tc,,d ")])), ["a", "b", "c", "d"]);
        assert_eq!(configured_paths(&conf(&[(ADDITIONAL_REVIEWER_PATHS_KEY, "  ")])).len(), 4);
    }

    /// raw 머리(측정 A) — 줄 차례와 값, 추론 값이 없으면 `None`.
    #[test]
    fn raw_header_and_resolved_profile_text() {
        let resolved = target("codex", "m", None).unwrap();
        let text = review_raw_content("본문\n", Some(Path::new("/h/.project_manager/local.conf")), Some("(p)"), &resolved);
        assert_eq!(
            text,
            format!(
                "# additional_reviewer raw 출력 (감사)\n# local_conf: /h/.project_manager/local.conf\n# resolved_profile: (p)\n# reviewer_source: structured\n\
                 # harness: codex\n# model: m\n# reasoning: None\n# command: {}\n\n본문\n",
                resolved.command()
            )
        );
        assert!(review_raw_content("", None, None, &resolved).starts_with("# additional_reviewer raw 출력 (감사)\n# reviewer_source: structured\n"));
        assert_eq!(
            resolved_reviewer_profile(&resolved, Some(120), Some(45.0)),
            format!("(reviewer_cmd={}, wall_timeout_sec=120, idle_timeout_sec=45.0, source=structured, harness=codex, model=m, reasoning=None)", resolved.command())
        );
        assert!(resolved_reviewer_profile(&resolved, None, None).contains("wall_timeout_sec=None, idle_timeout_sec=None"));
    }
}
