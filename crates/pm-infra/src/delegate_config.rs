//! 위임 대상 설정 해소와 raw 머리 (Python `infra/delegate_config.py`).
//!
//! `local.conf` 의 `delegate.<역할>[.hard].{harness,model,reasoning}` 와 `.fallback.*` 를 원자 묶음으로 읽고, 설정이 없거나 반쯤이면
//! 기본값으로 대신하지 않고 `DelegateError` 다. 위임 스위치 판정은 pm-core `delegate_run_rules::delegate_enabled` 하나다(채널 가드도
//! 같은 함수를 부른다). raw 머리의 `# at:` 은 현지 시각에 오프셋을 붙인다(D8). `_resolved_mapping` 은 R4-10 이 옮긴다.

use crate::clock::{now_local, Clock};
use crate::ctx::Ctx;
use crate::harness::contract::{known_harness, normalize_reasoning, validate_harness, ListingCtx, ListingError};
use pm_core::conf_schema::HARNESS_CHOICES;
use pm_core::delegate_errors::DelegateError;
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use std::path::Path;

pub use pm_core::delegate_run_rules::delegate_enabled;

/// 하네스·모델·추론 강도의 원자 묶음.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub harness: String,
    pub model: String,
    pub reasoning: Option<String>,
}

/// Python 사전 `conf.get(key)` — 같은 키가 여럿이면 마지막 값.
fn conf_get<'a>(conf: &'a [(String, String)], key: &str) -> Option<&'a str> {
    conf.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

/// `_validate_harness` — 계약 오류 글을 `DelegateError` 로 옮긴다.
fn checked_harness(harness: &str) -> Result<String, DelegateError> {
    known_harness(harness, &HARNESS_CHOICES).map(str::to_string).map_err(|error| DelegateError::new(error.to_string()))
}

/// `pm delegate` 가 띄우는 하네스의 묶음만 통과시킨다. 세션으로만 도는 하네스는 거절이다.
pub fn runnable(resolved: Resolved) -> Result<Resolved, DelegateError> {
    match validate_harness(&resolved.harness) {
        Ok(_) => Ok(resolved),
        Err(error) => Err(DelegateError::new(error.to_string())),
    }
}

/// 역할과 난이도의 설정 묶음 이름. `resolve_delegate` 가 이 아래의 세 칸을 읽는다.
pub fn tier_key(role: &str, tier: &str) -> String {
    format!("delegate.{role}{}", if tier == "hard" { ".hard" } else { "" })
}

/// `resolve_delegate(conf, role, tier, cli_harness, cli_model, cli_reasoning)` — CLI 가 하네스와 모델을 둘 다 주면 설정을 보지 않는다.
/// 아니면 티어 키 묶음을 통째로 읽는다(hard 는 normal 을 섞지 않는다).
pub fn resolve_delegate(
    conf: &[(String, String)],
    role: &str,
    tier: &str,
    cli_harness: Option<&str>,
    cli_model: Option<&str>,
    cli_reasoning: Option<&str>,
) -> Result<Resolved, DelegateError> {
    let cli_harness = cli_harness.filter(|value| !value.is_empty());
    let cli_model = cli_model.filter(|value| !value.is_empty());
    if cli_harness.is_some() || cli_model.is_some() {
        let (Some(harness), Some(model)) = (cli_harness, cli_model) else {
            return Err(DelegateError::new("--harness 와 --model 은 동반 필수(부분 override 금지·원자 tuple)."));
        };
        return Ok(Resolved {
            harness: checked_harness(harness)?,
            model: model.to_string(),
            reasoning: normalize_reasoning(cli_reasoning).map(str::to_string),
        });
    }
    let key = tier_key(role, tier);
    let harness = pm_pycompat::pyfmt::py_strip(conf_get(conf, &format!("{key}.harness")).unwrap_or(""));
    let model = pm_pycompat::pyfmt::py_strip(conf_get(conf, &format!("{key}.model")).unwrap_or(""));
    let reasoning = conf_get(conf, &format!("{key}.reasoning"));
    if harness.is_empty() || model.is_empty() {
        if tier == "hard" {
            return Err(DelegateError::new(format!(
                "hard 프로필 미설정({key}.harness/.model) — normal 로 수준 낮춤 금지·명시 설정을 요구한다. local.conf 에 hard 티어 세트를 통째로 \
                 설정하라."
            )));
        }
        return Err(DelegateError::new(format!(
            "역할 매핑 미설정({key}.harness/.model) — 말없는 대체 동작 금지. local.conf 에 delegate.<role>.harness/.model 을 설정하라."
        )));
    }
    Ok(Resolved { harness: checked_harness(harness)?, model: model.to_string(), reasoning: normalize_reasoning(reasoning).map(str::to_string) })
}

/// `resolve_fallback(conf, role, tier)` — `delegate.<역할>[.hard].fallback.*` 묶음. 세 키가 모두 없으면 대체 없음(None), 하나라도 있으면
/// 하네스와 모델이 모두 있어야 한다. hard 는 normal 대체를 물려받지 않는다.
pub fn resolve_fallback(conf: &[(String, String)], role: &str, tier: &str) -> Result<Option<Resolved>, DelegateError> {
    let key = format!("{}.fallback", tier_key(role, tier));
    let harness = pm_pycompat::pyfmt::py_strip(conf_get(conf, &format!("{key}.harness")).unwrap_or(""));
    let model = pm_pycompat::pyfmt::py_strip(conf_get(conf, &format!("{key}.model")).unwrap_or(""));
    let reasoning = conf_get(conf, &format!("{key}.reasoning"));
    let configured = !harness.is_empty() || !model.is_empty() || reasoning.is_some_and(|value| !pm_pycompat::pyfmt::py_strip(value).is_empty());
    if !configured {
        return Ok(None);
    }
    if harness.is_empty() || model.is_empty() {
        return Err(DelegateError::new(format!(
            "대체 하네스·모델 설정 불완전({key}.harness/.model) — 대체 하네스·모델은 원자 tuple 로 명시해야 한다. 부분 설정/조용한 기본값은 \
             허용하지 않는다."
        )));
    }
    Ok(Some(Resolved {
        harness: checked_harness(harness)?,
        model: model.to_string(),
        reasoning: normalize_reasoning(reasoning).map(str::to_string),
    }))
}

/// `_validate_reasoning(harness, reasoning, model=, cwd=)` — 실행과 같은 작업 폴더·자식 환경으로 허용집합을 확인한다. 자식 환경 정제를
/// 먼저 한다(추론 값이 없어도 정제 실패는 오류). 허용집합 밖·확인 불가는 안쪽 `DelegateError`, 모델 목록 조회의 그 밖의 실패는 엔진 오류다.
pub fn validate_reasoning(
    ctx: &Ctx,
    harness: &str,
    reasoning: Option<&str>,
    model: &str,
    cwd: &Path,
    listing: &ListingCtx,
) -> Result<Result<Option<String>, DelegateError>, EngineError> {
    let child_env = match crate::harness::delegate_env::child_env(Os::CURRENT, harness, ctx.env, cwd)? {
        Ok(env) => env,
        Err(error) => return Ok(Err(error)),
    };
    match crate::harness::contract::validate_reasoning(harness, reasoning, Some(model), cwd, &child_env, listing) {
        Ok(value) => Ok(Ok(value)),
        Err(ListingError::Contract(error)) => Ok(Err(DelegateError::new(error.to_string()))),
        Err(ListingError::Engine(error)) => Err(error),
    }
}

/// `resolved_delegate_profile` — stderr·raw 가 함께 쓰는 해소 묶음 글.
pub fn resolved_delegate_profile(harness: &str, model: &str, reasoning: Option<&str>) -> String {
    format!("(harness={harness}, model={model}, reasoning={})", reasoning.unwrap_or("None"))
}

/// `_format_meta` 의 인자.
pub struct RawMeta<'a> {
    pub argv: &'a [String],
    pub rc: i32,
    pub harness: &'a str,
    pub model: &'a str,
    pub elapsed: f64,
    pub stdout: &'a str,
    pub stderr: &'a str,
    pub attempt: &'a str,
    pub primary_raw: Option<&'a str>,
    pub reasoning: Option<&'a str>,
    pub local_conf_path: Option<&'a Path>,
    pub profile_source: &'a str,
    pub silence_sec: Option<f64>,
    pub idle_killed: bool,
    pub transport_sandbox_path: Option<&'a str>,
    pub transport_prompt_path: Option<&'a str>,
    pub transport_binding_mode: Option<&'a str>,
}

/// `_format_silence` — 관측 없음은 `n/a`, 무진행 판정으로 끊겼으면 사유를 붙인다.
fn format_silence(silence_sec: Option<f64>, idle_killed: bool) -> String {
    match silence_sec {
        None => "n/a (진행 신호 미관측)".to_string(),
        Some(value) if idle_killed => format!("{value:.1} (무진행 판정으로 중단)"),
        Some(value) => format!("{value:.1}"),
    }
}

/// `_format_meta` — raw 기록 본문(머리 + `## stdout` + `## stderr`). `# at:` 은 현지 시각과 오프셋이다(D8).
pub fn format_meta(meta: &RawMeta, clock: &dyn Clock) -> Result<String, EngineError> {
    let mut header = vec![
        "# pm delegate raw 출력 (감사)".to_string(),
        format!("# harness: {}", meta.harness),
        format!("# model: {}", meta.model),
        format!("# attempt: {}", meta.attempt),
    ];
    if let Some(local_conf) = meta.local_conf_path {
        header.push(format!("# local_conf: {}", crate::paths::display(local_conf)));
        header.push(format!("# profile_source: {}", meta.profile_source));
        header.push(format!("# resolved_profile: {}", resolved_delegate_profile(meta.harness, meta.model, meta.reasoning)));
    }
    if let Some(primary_raw) = meta.primary_raw.filter(|value| !value.is_empty()) {
        header.push(format!("# primary_raw: {primary_raw}"));
    }
    if let Some(path) = meta.transport_sandbox_path {
        header.push(format!("# transport_sandbox_path_lexical: {path}"));
    }
    if let Some(path) = meta.transport_prompt_path {
        header.push(format!("# transport_prompt_path_lexical: {path}"));
    }
    if let Some(mode) = meta.transport_binding_mode {
        header.push(format!("# transport_binding_mode: {mode}"));
    }
    header.push(format!("# argv: {}", meta.argv.join(" ")));
    header.push(format!("# rc: {}", meta.rc));
    header.push(format!("# elapsed_sec: {:.1}", meta.elapsed));
    header.push(format!("# silence_sec: {}", format_silence(meta.silence_sec, meta.idle_killed)));
    header.push(format!("# at: {}", now_local(clock)?));
    header.extend(["".to_string(), "## stdout".to_string(), meta.stdout.to_string(), "".to_string(), "## stderr".to_string(), meta.stderr.to_string()]);
    Ok(header.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::contract::ModelListings;
    use crate::harness::delegate_fixture::{FakeClock, Fixture};
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;
    use std::cell::RefCell;
    use std::sync::Arc;

    fn conf(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn resolved(harness: &str, model: &str, reasoning: Option<&str>) -> Resolved {
        Resolved { harness: harness.into(), model: model.into(), reasoning: reasoning.map(str::to_string) }
    }

    /// Python `test_resolve_config_maps_role`·`test_resolve_cli_full_override_ignores_config`·`test_resolve_hard_tier_read_wholesale`·
    /// `test_resolve_colon_model_id_whole`.
    #[test]
    fn resolve_maps_role_tier_and_cli_override() {
        let normal = conf(&[("delegate.developer.harness", "codex"), ("delegate.developer.model", "gpt-x"), ("delegate.developer.reasoning", "high")]);
        assert_eq!(resolve_delegate(&normal, "developer", "normal", None, None, None).unwrap(), resolved("codex", "gpt-x", Some("high")));
        assert_eq!(resolve_delegate(&normal, "developer", "normal", Some("claude"), Some("opus"), None).unwrap(), resolved("claude", "opus", None));
        let hard = conf(&[
            ("delegate.developer.harness", "codex"),
            ("delegate.developer.model", "normal-m"),
            ("delegate.developer.hard.harness", "codex"),
            ("delegate.developer.hard.model", "hard-m"),
            ("delegate.developer.hard.reasoning", "high"),
        ]);
        assert_eq!(resolve_delegate(&hard, "developer", "hard", None, None, None).unwrap(), resolved("codex", "hard-m", Some("high")));
        let colon = conf(&[("delegate.developer.harness", "opencode"), ("delegate.developer.model", "ollama/glm-5.2:cloud")]);
        assert_eq!(resolve_delegate(&colon, "developer", "normal", None, None, None).unwrap().model, "ollama/glm-5.2:cloud");
    }

    /// Python `test_resolve_hard_missing_fail_loud`·`test_resolve_hard_incomplete_fail_loud`·`test_resolve_unmapped_fail_loud`·
    /// `test_resolve_cli_partial_override_rejected`·`test_resolve_bad_harness_fail_loud`.
    #[test]
    fn resolve_fails_loud_without_defaults() {
        let normal_only = conf(&[("delegate.developer.harness", "codex"), ("delegate.developer.model", "normal-m")]);
        assert!(resolve_delegate(&normal_only, "developer", "hard", None, None, None).unwrap_err().message().contains("hard"));
        assert!(resolve_delegate(&conf(&[("delegate.developer.hard.harness", "codex")]), "developer", "hard", None, None, None).is_err());
        assert!(resolve_delegate(&[], "researcher", "normal", None, None, None).unwrap_err().message().contains("매핑 미설정"));
        assert!(resolve_delegate(&[], "developer", "normal", Some("codex"), None, None).unwrap_err().message().contains("동반 필수"));
        let bad = conf(&[("delegate.developer.harness", "gemini"), ("delegate.developer.model", "m")]);
        assert!(resolve_delegate(&bad, "developer", "normal", None, None, None).unwrap_err().message().contains("미지원 harness"));
        // 세션으로만 도는 하네스는 읽히고, `pm delegate` 에서만 거절한다.
        let agy = resolve_delegate(&[], "developer", "normal", Some("agy"), Some("m"), None).unwrap();
        assert!(runnable(agy).unwrap_err().message().contains("`pm session assign` 으로 맡긴다"));
        assert_eq!(runnable(resolved("codex", "m", None)).unwrap(), resolved("codex", "m", None));
    }

    /// Python `test_resolve_fallback_role_tier_atomic_and_no_default`·`test_fallback_is_documented_in_the_registry_not_seeded_into_conf`.
    #[test]
    fn fallback_is_atomic_and_has_no_default() {
        let normal = conf(&[
            ("delegate.developer.fallback.harness", "claude"),
            ("delegate.developer.fallback.model", "opus"),
            ("delegate.developer.fallback.reasoning", "high"),
        ]);
        assert_eq!(resolve_fallback(&normal, "developer", "normal").unwrap(), Some(resolved("claude", "opus", Some("high"))));
        assert_eq!(resolve_fallback(&normal, "developer", "hard").unwrap(), None);
        let hard = conf(&[
            ("delegate.developer.hard.fallback.harness", "opencode"),
            ("delegate.developer.hard.fallback.model", "prov/hard"),
            ("delegate.developer.hard.fallback.reasoning", "max"),
        ]);
        assert_eq!(resolve_fallback(&hard, "developer", "hard").unwrap(), Some(resolved("opencode", "prov/hard", Some("max"))));
        let partial = conf(&[("delegate.developer.fallback.harness", "claude")]);
        assert!(resolve_fallback(&partial, "developer", "normal").unwrap_err().message().contains("불완전"));
        assert_eq!(resolve_fallback(&[], "developer", "normal").unwrap(), None);
    }

    /// Python `test_the_delegate_switch_on_values_are_the_engine_verdict`·`test_home_separates_code_and_pm_config` 의 켜짐 판정.
    #[test]
    fn delegate_switch_values_are_the_engine_verdict() {
        for value in pm_core::conf_schema::DELEGATE_ENABLED_VALUES {
            assert!(delegate_enabled(&conf(&[("delegate.enabled", &value.to_uppercase())])).unwrap());
        }
        for value in pm_core::conf_schema::DELEGATE_DISABLED_VALUES {
            assert!(!delegate_enabled(&conf(&[("delegate.enabled", value)])).unwrap());
        }
        assert!(delegate_enabled(&[]).unwrap());
        assert!(delegate_enabled(&conf(&[("delegate.enabled", "  ")])).unwrap());
        // 마지막 키가 이긴다(설정 읽기의 사전과 같다).
        assert!(!delegate_enabled(&conf(&[("delegate.enabled", "true"), ("delegate.enabled", " Off ")])).unwrap());
    }

    /// D2: 켜짐·꺼짐 어느 표에도 없는 값은 꺼짐으로 읽지 않고 오류다.
    #[test]
    fn unknown_enabled_value_is_an_error() {
        let error = delegate_enabled(&conf(&[("delegate.enabled", "flase")])).unwrap_err();
        assert_eq!(error.message(), "delegate.enabled 값을 알 수 없습니다: 'flase' — 켜기 true/1/yes/on, 끄기 false/0/no/off");
    }

    fn validated(fixture: &Fixture, harness: &str, reasoning: Option<&str>, model: &str) -> Result<Option<String>, DelegateError> {
        let git = crate::git::scripted::ScriptedGit::new();
        let ctx = fixture.ctx(&git);
        let mut listings = ModelListings::new();
        let listing = ListingCtx {
            listings: RefCell::new(&mut listings),
            env: &fixture.env,
            base: fixture.root(),
            clock: Arc::new(FakeClock::default()),
            interrupt: None,
        };
        validate_reasoning(&ctx, harness, reasoning, model, fixture.root(), &listing).unwrap()
    }

    /// Python `test_reasoning_codex_accepts_xhigh`·`test_reasoning_codex_out_of_set_fail_loud`·`test_reasoning_claude_measured_set`·
    /// `test_reasoning_none_omits_flag`(정적 허용집합 — 모델 목록을 조회하지 않는다).
    #[test]
    fn reasoning_follows_the_measured_sets() {
        let fixture = Fixture::new();
        assert_eq!(validated(&fixture, "codex", Some("xhigh"), "gpt-x").unwrap().as_deref(), Some("xhigh"));
        assert!(validated(&fixture, "codex", Some("ultra"), "gpt-x").unwrap_err().message().contains("허용집합"));
        for value in ["low", "medium", "high", "xhigh", "max"] {
            assert_eq!(validated(&fixture, "claude", Some(value), "opus").unwrap().as_deref(), Some(value));
        }
        assert!(validated(&fixture, "claude", Some("ultra"), "opus").unwrap_err().message().contains("허용집합"));
        assert_eq!(validated(&fixture, "codex", Some("max"), "gpt-x").unwrap().as_deref(), Some("max"));
        assert_eq!(validated(&fixture, "claude", None, "opus").unwrap(), None);
        assert_eq!(validated(&fixture, "opencode", Some(""), "prov/m").unwrap(), None);
    }

    fn meta<'a>(argv: &'a [String], rc: i32, silence: Option<f64>, idle_killed: bool) -> RawMeta<'a> {
        RawMeta {
            argv,
            rc,
            harness: "codex",
            model: "m",
            elapsed: 12.0,
            stdout: "",
            stderr: "",
            attempt: "primary",
            primary_raw: None,
            reasoning: None,
            local_conf_path: None,
            profile_source: "local-conf",
            silence_sec: silence,
            idle_killed,
            transport_sandbox_path: None,
            transport_prompt_path: None,
            transport_binding_mode: None,
        }
    }

    /// Python `test_raw_header_records_silence_seconds`.
    #[test]
    fn raw_header_records_silence_seconds() {
        let argv = vec!["codex".to_string()];
        let killed = format_meta(&meta(&argv, 1, Some(931.4), true), &FIXED_CLOCK).unwrap();
        assert!(killed.contains("# silence_sec: 931.4 (무진행 판정으로 중단)"));
        let plain = format_meta(&meta(&argv, 0, Some(2.0), false), &FIXED_CLOCK).unwrap();
        assert!(plain.contains("# silence_sec: 2.0") && !plain.contains("무진행"));
        let blind = format_meta(&meta(&argv, 0, None, false), &FIXED_CLOCK).unwrap();
        assert!(blind.contains("# silence_sec: n/a (진행 신호 미관측)"));
    }

    /// D8: raw 머리 `# at:` 은 현지 시각에 오프셋을 붙인다.
    #[test]
    fn raw_header_time_has_offset() {
        let argv = vec!["codex".to_string(), "exec".to_string()];
        let text = format_meta(&meta(&argv, 0, None, false), &FIXED_CLOCK).unwrap();
        assert_eq!(
            text,
            "# pm delegate raw 출력 (감사)\n# harness: codex\n# model: m\n# attempt: primary\n# argv: codex exec\n# rc: 0\n# elapsed_sec: 12.0\n\
             # silence_sec: n/a (진행 신호 미관측)\n# at: 2026-12-10T09:00:00+09:00\n\n## stdout\n\n\n## stderr\n"
        );
    }
}
