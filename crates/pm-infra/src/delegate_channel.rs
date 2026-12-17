//! 위임 채널 판정 (Python `app/delegate_channel.py` 의 `decide`·`_remediation`·`_claude_native_model_warning` 과 준비의 채널 확인
//! `cli/delegate_cmd._reject_cross_role_prepare`).
//!
//! 판정은 PM 하네스와 역할 매핑 하네스가 같으면 native(허용), 다르면 cross(거부)다. 행 차례: 입력 정규화 → 0.5 스위치 → 2 매핑
//! 미설정 → 3 설정 오류 → 4 같은 하네스(Claude 면 카드 model 경고) → 5 다른 하네스. 결과는 갈래 값(`ChannelRow`)을 가진 구조체라
//! 부르는 쪽은 사유 글을 보지 않고 갈래로 가른다. 판정을 내지 못하는 경우(판정 입력 아님, 스위치 모르는 값, 카드 없음·깨짐)는
//! 엔진 오류다. 7단계 훅도 이 `decide` 를 부른다.
//!
//! Python 판과 다른 점: 스위치 모르는 값은 꺼짐이 아니라 오류(R4-06 D2), 준비는 deny 판정(설정 오류 포함)을 모두 거절한다(D1).

use crate::delegate_config::{delegate_enabled, resolve_delegate};
use crate::delegate_execute::session_harness;
use crate::env::Env;
use crate::harness::watchdog::HARNESS_SESSIONS;
use crate::lease_store::runtime_skill_entry;
use crate::native_agent_card::{read_claude_native_agent_model, ENABLED_REMEDIATION};
use pm_core::conf_schema::ROLE_CHOICES;
use pm_core::delegate_channel_rules::{
    is_unrendered_model_token, mapping_is_unset, ChannelDecision, ChannelRow, CLUSTER_PLACEHOLDER, CODEX_PROMPT_DIR, TICKET_PLACEHOLDER,
    WORKTREE_PLACEHOLDER,
};
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_run_rules::TIER_CHOICES;
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::review::INTERNAL_REVIEW_ROLE;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::path::Path;

const CLAUDE: &str = "claude";
const HARD_TIER: &str = "hard";
const DEVELOPER_ROLE: &str = "developer";
const DELEGATE_SKILL: &str = "pm-dev-delegate";
const VALUE_ERROR: &str = "ValueError";

/// 안내 명령의 해석기 표기(Python `delegate_env._prescribed_interpreter`, R4-06 이 넘김). Windows 는 런처 `py`.
pub fn prescribed_interpreter() -> &'static str {
    match Os::CURRENT {
        Os::Windows => "py",
        Os::Other => "python3",
    }
}

/// cross 거부의 실행형 해결 방법(Python `_remediation`). 스킬 표기는 이 하네스의 사용자 호출 표기(`/`·`$`).
fn remediation(role: &str, tier: &str, env: &Env) -> String {
    let skill = runtime_skill_entry(env, DELEGATE_SKILL);
    let interpreter = prescribed_interpreter();
    if role == INTERNAL_REVIEW_ROLE {
        return format!(
            "{skill} 스킬로 위임하라 (실행형 해결 방법: backbone `{interpreter} .project_manager/tools/pm_delegate.py --role {role} --cluster \
             {CLUSTER_PLACEHOLDER} --cwd {WORKTREE_PLACEHOLDER}`)"
        );
    }
    let tier_arg = if tier == HARD_TIER { " --tier hard" } else { "" };
    let prompt_file = format!("{CODEX_PROMPT_DIR}/manual-{role}-{tier}-prompt.md");
    format!(
        "{skill} 스킬로 위임하라 (실행형 해결 방법: 1) 프롬프트를 파일로 저장한 뒤(경로: `{prompt_file}`) 2) backbone `{interpreter} \
         .project_manager/tools/pm_delegate.py --role {role}{tier_arg} --prompt-file {prompt_file} --cwd {WORKTREE_PLACEHOLDER} --ticket \
         {TICKET_PLACEHOLDER}`)"
    )
}

/// Claude 카드 model 이 설정과 다르거나 렌더되지 않았으면 경고 글, 같으면 빈 글(Python `_claude_native_model_warning`). 카드를
/// 읽지 못하면 엔진 오류다.
fn claude_native_model_warning(root: &Path, role: &str, tier: &str, model: &str) -> Result<String, EngineError> {
    let (card_model, card) = read_claude_native_agent_model(root, role, tier)?;
    match card_model {
        Some(value) if !is_unrendered_model_token(&value) => Ok(if value == model {
            String::new()
        } else {
            format!(
                "[delegate-channel/warn] Claude native model 불일치(role={role}, tier={tier}, conf_model={model}, card={card}, card_model={value}) — \
                 위임은 막지 않는다"
            )
        }),
        unrendered => Ok(format!(
            "[delegate-channel/warn] Claude native model 카드 미렌더(role={role}, tier={tier}, conf_model={model}, card={card}, card_model={}) — \
             카드가 지금 설정으로 렌더되지 않았다: 채택자 트리면 `pm-update` 로 카드를 다시 렌더하라. 위임은 막지 않는다",
            unrendered.filter(|value| !value.is_empty()).unwrap_or_else(|| "(없음)".into())
        )),
    }
}

fn decision(row: ChannelRow, reason: String, harness: &str, model: &str) -> ChannelDecision {
    ChannelDecision { row, reason, harness: harness.to_string(), model: model.to_string() }
}

/// 위임 채널 판정(Python `decide(home, role, tier, conf, self_harness)`). 입력 정규화(하네스 strip·lower, 역할 strip, 등급
/// strip·lower)와 판정 입력이 아닐 때의 `ValueError` 글이 Python 과 같다. 스위치 모르는 값은 `DelegateError` 엔진 오류(R4-06 D2).
/// `env` 는 해결 방법 글의 스킬 표기만 읽는다.
pub fn decide(
    root: &Path,
    role: &str,
    tier: &str,
    conf: &[(String, String)],
    self_harness: &str,
    env: &Env,
) -> Result<ChannelDecision, EngineError> {
    let self_name = py_strip(self_harness).to_lowercase();
    if !HARNESS_SESSIONS.iter().any(|(name, _)| *name == self_name) {
        return Err(EngineError::new(VALUE_ERROR, format!("위임 채널 판정 입력의 하네스를 알 수 없다: {}", py_repr_str(self_harness))));
    }
    let role_name = py_strip(role);
    let tier_name = py_strip(tier).to_lowercase();
    if !ROLE_CHOICES.contains(&role_name) || !TIER_CHOICES.contains(&tier_name.as_str()) || (tier_name == HARD_TIER && role_name != DEVELOPER_ROLE) {
        return Err(EngineError::new(
            VALUE_ERROR,
            format!("위임 채널 판정 입력의 역할/티어가 프레임워크 역할이 아니다: {}/{}", py_repr_str(role), py_repr_str(tier)),
        ));
    }
    if !delegate_enabled(conf)? {
        return Ok(decision(ChannelRow::SwitchOff, format!("[delegate-channel/deny] 위임이 꺼져 있습니다 — {ENABLED_REMEDIATION}"), "", ""));
    }
    if mapping_is_unset(role_name, &tier_name, conf) {
        let key = format!("delegate.{role_name}{}", if tier_name == HARD_TIER { ".hard" } else { "" });
        return Ok(decision(ChannelRow::MappingUnset, format!("[delegate-channel/allow] 역할 매핑 미설정({key}.harness/.model)"), "", ""));
    }
    let resolved = match resolve_delegate(conf, role_name, &tier_name, None, None, None) {
        Ok(resolved) => resolved,
        Err(error) => return Ok(decision(ChannelRow::ConfigError, format!("[delegate-channel/deny] 위임 설정 오류: {error}"), "", "")),
    };
    let (harness, model) = (resolved.harness.as_str(), resolved.model.as_str());
    if harness == self_name {
        if self_name == CLAUDE {
            let warning = claude_native_model_warning(root, role_name, &tier_name, model)?;
            if !warning.is_empty() {
                return Ok(decision(ChannelRow::NativeCardWarning, warning, harness, model));
            }
        }
        return Ok(decision(ChannelRow::NativeMatch, format!("[delegate-channel/allow] conf 와 native harness 일치({harness})"), harness, model));
    }
    Ok(decision(
        ChannelRow::Cross,
        format!("[delegate-channel/deny] conf 는 {harness}/{model} — {}", remediation(role_name, &tier_name, env)),
        harness,
        model,
    ))
}

/// 준비의 채널 확인 결과.
#[derive(Debug, PartialEq, Eq)]
pub enum PrepareChannel {
    /// 같은 하네스, 카드 경고 없음.
    Quiet,
    /// 표준 오류 한 줄(글 전체).
    Warn(String),
    /// 준비 거절(종료 1).
    Refuse(DelegateError),
}

/// 준비의 채널 확인(Python `_reject_cross_role_prepare`). PM 하네스(`session_harness`)를 모르면 판정을 부르지 않고 경고 뒤 통과(하네스
/// 밖 터미널의 손 준비, PM 확인 2). 판정의 갈래로 가른다: 일치는 조용히, 매핑 미설정·카드 경고는 경고 뒤 통과, cross 는 cross 글로
/// 거절, 설정 오류·스위치 꺼짐은 그 사유로 거절(D1). 판정 오류는 엔진 오류로 올린다(통과시키지 않는다).
pub fn prepare_channel_check(root: &Path, role: &str, tier: &str, conf: &[(String, String)], env: &Env) -> Result<PrepareChannel, EngineError> {
    let Some(pm_harness) = session_harness(env) else {
        return Ok(PrepareChannel::Warn(
            "[pm-delegate/warn] PM 하네스를 알 수 없음(하네스 세션 환경 변수가 없거나 둘 이상) — cross 역할 거부 판정 없이 prepare 통과(fail-open)"
                .into(),
        ));
    };
    let result = decide(root, role, tier, conf, pm_harness, env)?;
    Ok(match result.row {
        ChannelRow::NativeMatch => PrepareChannel::Quiet,
        ChannelRow::MappingUnset | ChannelRow::NativeCardWarning => {
            PrepareChannel::Warn(format!("[pm-delegate/warn] {} — prepare 통과(fail-open)", result.reason))
        }
        ChannelRow::Cross => {
            let target = if role == INTERNAL_REVIEW_ROLE { "--cluster C-<ticket-group>" } else { "--ticket <T-NNNN>" };
            PrepareChannel::Refuse(DelegateError::new(format!(
                "cross 역할은 수동 prepare 가 거부됩니다({}) — 주인 없는 빈 양식을 만들지 않는다. 이 역할의 위임은 실 실행(pm_delegate.py --role {role} \
                 {target} --cwd <worktree> ...)이 안에서 자동으로 prepare 한다.",
                result.reason
            )))
        }
        ChannelRow::ConfigError | ChannelRow::SwitchOff => PrepareChannel::Refuse(DelegateError::new(result.reason)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    const ROLES: [&str; 4] = ["architect", "code-reviewer", "developer", "researcher"];

    fn conf(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn env(pairs: &[(&str, &str)]) -> Env {
        Env::from_pairs(pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())))
    }

    fn cards(root: &Path, model_line: Option<&str>) {
        let dir = root.join(".claude").join("agents");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["architect", "code-reviewer", "developer", "developer-hard", "researcher"] {
            let line = model_line.map(|line| format!("{line}\n")).unwrap_or_default();
            std::fs::write(dir.join(format!("{name}.md")), format!("---\nname: x\n{line}---\n\n본문\n")).unwrap();
        }
    }

    fn mapping(harness: &str, model: &str) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        for role in ROLES {
            pairs.push((format!("delegate.{role}.harness"), harness.to_string()));
            pairs.push((format!("delegate.{role}.model"), model.to_string()));
        }
        pairs.push(("delegate.developer.hard.harness".into(), harness.to_string()));
        pairs.push(("delegate.developer.hard.model".into(), model.to_string()));
        pairs
    }

    /// `test_neutral_core_decision_table_matrix` — 역할 4 × self/cross/미설정 × 스위치 켜짐/꺼짐(PM 하네스 opencode).
    #[test]
    fn neutral_core_decision_table() {
        let home = TempDir::new();
        for role in ROLES {
            for mapped in ["self", "cross", "absent"] {
                for enabled in [true, false] {
                    let mut pairs = vec![("delegate.enabled".to_string(), if enabled { "true" } else { "false" }.to_string())];
                    if mapped != "absent" {
                        pairs.push((format!("delegate.{role}.harness"), if mapped == "self" { "opencode" } else { "claude" }.into()));
                        pairs.push((format!("delegate.{role}.model"), "fixture-model".into()));
                    }
                    let result = decide(home.path(), role, "normal", &pairs, "opencode", &env(&[])).unwrap();
                    let expected = if !enabled || mapped == "cross" { "deny" } else { "allow" };
                    assert_eq!(result.verdict(), expected, "{role} {mapped} {enabled}");
                    let row = match (enabled, mapped) {
                        (false, _) => ChannelRow::SwitchOff,
                        (true, "self") => ChannelRow::NativeMatch,
                        (true, "cross") => ChannelRow::Cross,
                        _ => ChannelRow::MappingUnset,
                    };
                    assert_eq!(result.row, row);
                }
            }
        }
        let off = decide(home.path(), "architect", "normal", &conf(&[("delegate.enabled", "false")]), "codex", &env(&[])).unwrap();
        assert_eq!(off.reason, "[delegate-channel/deny] 위임이 꺼져 있습니다 — local.conf 에 `delegate.enabled=true` 를 두거나 그 줄을 지우세요(기본 허용).");
        assert_eq!((off.harness.as_str(), off.model.as_str()), ("", ""));
    }

    /// 표 6-2 의 24칸 행(하네스 3 × 역할 4 × 등급 2, 카드 맞음): 설정마다 갈래 수.
    #[test]
    fn decision_table_counts_per_configuration() {
        let home = TempDir::new();
        cards(home.path(), Some("model: sonnet"));
        let count = |pairs: &[(String, String)]| {
            let mut tally = std::collections::BTreeMap::<String, usize>::new();
            for harness in ["claude", "codex", "opencode"] {
                for role in ROLES {
                    for tier in TIER_CHOICES {
                        let key = match decide(home.path(), role, tier, pairs, harness, &env(&[])) {
                            Ok(result) => format!("{:?}", result.row),
                            Err(error) => error.kind,
                        };
                        *tally.entry(key).or_default() += 1;
                    }
                }
            }
            tally.into_iter().collect::<Vec<_>>()
        };
        let tally = |rows: &[(&str, usize)]| rows.iter().map(|(key, n)| (key.to_string(), *n)).collect::<Vec<_>>();
        assert_eq!(count(&[]), tally(&[("MappingUnset", 15), ("ValueError", 9)]));
        assert_eq!(count(&mapping("claude", "sonnet")), tally(&[("Cross", 10), ("NativeMatch", 5), ("ValueError", 9)]));
        assert_eq!(count(&mapping("codex", "gpt-x")), tally(&[("Cross", 10), ("NativeMatch", 5), ("ValueError", 9)]));
        assert_eq!(count(&mapping("harnessx", "m")), tally(&[("ConfigError", 15), ("ValueError", 9)]));
        let mut normal_only = mapping("codex", "gpt-x");
        normal_only.retain(|(key, _)| !key.contains(".hard."));
        assert_eq!(count(&normal_only), tally(&[("Cross", 8), ("MappingUnset", 3), ("NativeMatch", 4), ("ValueError", 9)]));
        let mut off = mapping("codex", "gpt-x");
        off.push(("delegate.enabled".into(), "false".into()));
        assert_eq!(count(&off), tally(&[("SwitchOff", 15), ("ValueError", 9)]));
        let mut typo = mapping("codex", "gpt-x");
        typo.push(("delegate.enabled".into(), "flase".into()));
        assert_eq!(count(&typo), tally(&[("DelegateError", 15), ("ValueError", 9)]), "D2: 모르는 값은 판정 오류");
        let harness_only: Vec<(String, String)> = mapping("codex", "").into_iter().filter(|(key, _)| key.ends_with(".harness")).collect();
        assert_eq!(count(&harness_only), tally(&[("ConfigError", 15), ("ValueError", 9)]));
    }

    /// 판정 입력 아님(이상한 입력 8) — Python repr 글의 `ValueError`, `"Claude "`·`" hard "` 는 정규화.
    #[test]
    fn odd_inputs_are_value_errors_or_normalized() {
        let home = TempDir::new();
        let none = env(&[]);
        let error = |harness: &str, role: &str, tier: &str| decide(home.path(), role, tier, &[], harness, &none).unwrap_err();
        assert_eq!(error("", "architect", "normal").detail, "위임 채널 판정 입력의 하네스를 알 수 없다: ''");
        assert_eq!(error("x", "architect", "normal").detail, "위임 채널 판정 입력의 하네스를 알 수 없다: 'x'");
        assert_eq!(error("codex", "Architect", "normal").detail, "위임 채널 판정 입력의 역할/티어가 프레임워크 역할이 아니다: 'Architect'/'normal'");
        assert_eq!(error("codex", "architect", "HARD").detail, "위임 채널 판정 입력의 역할/티어가 프레임워크 역할이 아니다: 'architect'/'HARD'");
        assert_eq!(error("codex", "additional-reviewer", "normal").kind, "ValueError");
        assert_eq!(decide(home.path(), "architect", "normal", &[], "Claude ", &none).unwrap().row, ChannelRow::MappingUnset);
        let hard = decide(home.path(), "developer", " hard ", &[], "codex", &none).unwrap();
        assert_eq!(hard.reason, "[delegate-channel/allow] 역할 매핑 미설정(delegate.developer.hard.harness/.model)");
    }

    /// `test_tier_mapping_matches_engine_base_or_hard_without_inheritance`·`test_mapping_resolution_matches_real_engine_full_boundary_matrix`
    /// (바꿔 옮김: 엔진 해소와 비교하던 16칸을 기대값 표로) — hard 는 normal 을 물려받지 않고 비표준·대체 키는 판정에 닿지 않는다.
    #[test]
    fn tier_mapping_boundary_matrix() {
        let home = TempDir::new();
        let none = env(&[]);
        let base = conf(&[
            ("delegate.enabled", "true"),
            ("delegate.developer.harness", "opencode"),
            ("delegate.developer.model", "normal-model"),
            ("delegate.developer.normal.harness", "claude"),
            ("delegate.developer.normal.model", "must-be-ignored"),
            ("delegate.developer.hard.harness", "claude"),
            ("delegate.developer.hard.model", "hard-model"),
        ]);
        let normal = decide(home.path(), "developer", "normal", &base, "opencode", &none).unwrap();
        assert_eq!((normal.verdict(), normal.harness.as_str(), normal.model.as_str()), ("allow", "opencode", "normal-model"));
        let hard = decide(home.path(), "developer", "hard", &base, "opencode", &none).unwrap();
        assert_eq!((hard.verdict(), hard.harness.as_str(), hard.model.as_str()), ("deny", "claude", "hard-model"));
        for tier in TIER_CHOICES {
            for configured in [false, true] {
                for nonstandard in [false, true] {
                    for fallback in [false, true] {
                        let key = format!("delegate.developer{}", if tier == "hard" { ".hard" } else { "" });
                        let mut pairs = conf(&[("delegate.enabled", "true")]);
                        if configured {
                            pairs.push((format!("{key}.harness"), "opencode".into()));
                            pairs.push((format!("{key}.model"), format!("{tier}-standard")));
                        }
                        if nonstandard {
                            pairs.push(("delegate.developer.normal.harness".into(), "claude".into()));
                            pairs.push(("delegate.developer.normal.model".into(), "must-be-ignored".into()));
                        }
                        if fallback {
                            pairs.push((format!("{key}.fallback.harness"), "claude".into()));
                            pairs.push((format!("{key}.fallback.model"), "fallback-must-be-ignored".into()));
                        }
                        let result = decide(home.path(), "developer", tier, &pairs, "opencode", &none).unwrap();
                        assert_eq!(result.verdict(), "allow");
                        let expected = if configured { ("opencode".to_string(), format!("{tier}-standard")) } else { (String::new(), String::new()) };
                        assert_eq!((result.harness, result.model), expected, "{tier} {configured} {nonstandard} {fallback}");
                    }
                }
            }
        }
    }

    /// cross 해결 방법 글 — 스킬 표기(`/`·`$`), 해석기, `--tier hard`, 프롬프트 경로, code-reviewer 의 묶음 꼴.
    #[test]
    fn cross_remediation_text() {
        let home = TempDir::new();
        let python = prescribed_interpreter();
        let codex_conf = conf(&[("delegate.developer.hard.harness", "codex"), ("delegate.developer.hard.model", "gpt-x"),
            ("delegate.code-reviewer.harness", "codex"), ("delegate.code-reviewer.model", "gpt-x")]);
        let hard = decide(home.path(), "developer", "hard", &codex_conf, "claude", &env(&[])).unwrap();
        assert_eq!(hard.reason, format!(
            "[delegate-channel/deny] conf 는 codex/gpt-x — /pm-dev-delegate 스킬로 위임하라 (실행형 해결 방법: 1) 프롬프트를 파일로 저장한 뒤(경로: \
             `.project_manager/.local/delegate/manual-developer-hard-prompt.md`) 2) backbone `{python} .project_manager/tools/pm_delegate.py --role \
             developer --tier hard --prompt-file .project_manager/.local/delegate/manual-developer-hard-prompt.md --cwd <worktree> --ticket <T-NNNN>`)"
        ));
        let review = decide(home.path(), "code-reviewer", "normal", &codex_conf, "opencode", &env(&[("CODEX_CI", "1")])).unwrap();
        assert_eq!(review.reason, format!(
            "[delegate-channel/deny] conf 는 codex/gpt-x — $pm-dev-delegate 스킬로 위임하라 (실행형 해결 방법: backbone `{python} \
             .project_manager/tools/pm_delegate.py --role code-reviewer --cluster C-<ticket-group> --cwd <worktree>`)"
        ));
        assert_eq!(python, if cfg!(windows) { "py" } else { "python3" });
    }

    /// `test_rendered_card_with_wrong_model_is_still_a_mismatch`·`test_unrendered_source_card_is_diagnosed_as_unrendered_not_mismatch`·
    /// `test_claude_hard_tier_*`·`test_claude_agent_card_*_scalar_*`·`…inline_comment_is_quiet_allow`·
    /// `test_codex_hard_and_opencode_native_do_not_read_claude_cards` — Claude 같은 하네스에서만 카드를 읽고, 일치는 조용히,
    /// 불일치·미렌더는 경고, 카드 없음은 엔진 오류.
    #[test]
    fn claude_card_warnings_and_errors() {
        let home = TempDir::new();
        let none = env(&[]);
        let claude = mapping("claude", "sonnet");
        let row = |line: Option<&str>, role: &str, tier: &str| {
            cards(home.path(), line);
            decide(home.path(), role, tier, &claude, "claude", &none)
        };
        assert_eq!(row(Some("model: sonnet"), "architect", "normal").unwrap().row, ChannelRow::NativeMatch);
        assert_eq!(row(Some("model: sonnet # 주석"), "architect", "normal").unwrap().row, ChannelRow::NativeMatch);
        assert_eq!(row(Some("model: \"sonnet\""), "architect", "normal").unwrap().row, ChannelRow::NativeMatch);
        let quoted = row(Some("model: \"son#net\""), "architect", "normal").unwrap();
        assert!(quoted.reason.ends_with("card=.claude/agents/architect.md, card_model=son#net) — 위임은 막지 않는다"), "{}", quoted.reason);
        let mismatch = row(Some("model: opus"), "developer", "hard").unwrap();
        assert_eq!((mismatch.row, mismatch.harness.as_str(), mismatch.model.as_str()), (ChannelRow::NativeCardWarning, "claude", "sonnet"));
        assert_eq!(mismatch.reason, "[delegate-channel/warn] Claude native model 불일치(role=developer, tier=hard, conf_model=sonnet, card=.claude/agents/developer-hard.md, card_model=opus) — 위임은 막지 않는다");
        let token = row(Some("model: \"{{DELEGATE_MODEL_X}}\""), "architect", "normal").unwrap();
        assert_eq!(token.reason, "[delegate-channel/warn] Claude native model 카드 미렌더(role=architect, tier=normal, conf_model=sonnet, card=.claude/agents/architect.md, card_model={{DELEGATE_MODEL_X}}) — 카드가 지금 설정으로 렌더되지 않았다: 채택자 트리면 `pm-update` 로 카드를 다시 렌더하라. 위임은 막지 않는다");
        assert!(row(None, "architect", "normal").unwrap().reason.contains("card_model=(없음)) — 카드가"));
        std::fs::remove_dir_all(home.path().join(".claude")).unwrap();
        assert_eq!(decide(home.path(), "architect", "normal", &claude, "claude", &none).unwrap_err().kind, "FileNotFoundError");
        // codex·opencode 같은 하네스 판정은 Claude 카드를 읽지 않는다(카드가 없어도 일치).
        for harness in ["codex", "opencode"] {
            let own = mapping(harness, "m");
            assert_eq!(decide(home.path(), "developer", "hard", &own, harness, &none).unwrap().row, ChannelRow::NativeMatch);
        }
    }

    /// 준비 채널 확인 갈래(표 6-3): 표식 없음·둘은 판정 없이 경고(깨진 카드도 읽지 않음), 매핑 미설정 경고, 일치 조용, 카드 경고,
    /// cross 거절 글, 설정 오류·스위치 꺼짐은 그 사유로 거절(D1, `test_reject_cross_role_prepare_does_not_misclassify…` 바꿔 옮김),
    /// 깨진 카드는 엔진 오류(`fail_open_and_single_stderr_line_when_decide_raises` 바꿔 옮김).
    #[test]
    fn prepare_channel_branches() {
        let home = TempDir::new();
        std::fs::create_dir_all(home.path().join(".claude").join("agents")).unwrap();
        std::fs::write(home.path().join(".claude/agents/architect.md"), "broken\n").unwrap();
        let claude_map = conf(&[("delegate.architect.harness", "claude"), ("delegate.architect.model", "sonnet")]);
        let unknown = "[pm-delegate/warn] PM 하네스를 알 수 없음(하네스 세션 환경 변수가 없거나 둘 이상) — cross 역할 거부 판정 없이 prepare 통과(fail-open)";
        for markers in [vec![], vec![("CLAUDECODE", "1"), ("CODEX_THREAD_ID", "t")]] {
            assert_eq!(prepare_channel_check(home.path(), "architect", "normal", &claude_map, &env(&markers)).unwrap(), PrepareChannel::Warn(unknown.into()));
        }
        let claude = env(&[("CLAUDECODE", "1")]);
        assert_eq!(prepare_channel_check(home.path(), "architect", "normal", &claude_map, &claude).unwrap_err().kind, "ValueError");
        assert_eq!(
            prepare_channel_check(home.path(), "architect", "normal", &[], &claude).unwrap(),
            PrepareChannel::Warn("[pm-delegate/warn] [delegate-channel/allow] 역할 매핑 미설정(delegate.architect.harness/.model) — prepare 통과(fail-open)".into())
        );
        std::fs::write(home.path().join(".claude/agents/architect.md"), "---\nmodel: sonnet\n---\n").unwrap();
        assert_eq!(prepare_channel_check(home.path(), "architect", "normal", &claude_map, &claude).unwrap(), PrepareChannel::Quiet);
        std::fs::write(home.path().join(".claude/agents/architect.md"), "---\nmodel: opus\n---\n").unwrap();
        let PrepareChannel::Warn(warning) = prepare_channel_check(home.path(), "architect", "normal", &claude_map, &claude).unwrap() else { panic!() };
        assert!(warning.starts_with("[pm-delegate/warn] [delegate-channel/warn] Claude native model 불일치(") && warning.ends_with("위임은 막지 않는다 — prepare 통과(fail-open)"));
        let PrepareChannel::Refuse(cross) = prepare_channel_check(home.path(), "architect", "normal", &claude_map, &env(&[("OPENCODE", "1")])).unwrap() else { panic!() };
        assert!(cross.message().starts_with("cross 역할은 수동 prepare 가 거부됩니다([delegate-channel/deny] conf 는 claude/sonnet — /pm-dev-delegate 스킬로"), "{cross}");
        assert!(cross.message().ends_with(") — 주인 없는 빈 양식을 만들지 않는다. 이 역할의 위임은 실 실행(pm_delegate.py --role architect --ticket <T-NNNN> --cwd <worktree> ...)이 안에서 자동으로 prepare 한다."));
        let config_error = conf(&[("delegate.architect.harness", "codex")]);
        let PrepareChannel::Refuse(refused) = prepare_channel_check(home.path(), "architect", "normal", &config_error, &claude).unwrap() else { panic!() };
        assert!(refused.message().starts_with("[delegate-channel/deny] 위임 설정 오류: 역할 매핑 미설정(delegate.architect.harness/.model)"), "{refused}");
        let off = conf(&[("delegate.enabled", "off")]);
        let PrepareChannel::Refuse(switch) = prepare_channel_check(home.path(), "architect", "normal", &off, &claude).unwrap() else { panic!() };
        assert!(switch.message().starts_with("[delegate-channel/deny] 위임이 꺼져 있습니다"));
        let review_map = conf(&[("delegate.code-reviewer.harness", "codex"), ("delegate.code-reviewer.model", "m")]);
        let PrepareChannel::Refuse(review) = prepare_channel_check(home.path(), "code-reviewer", "normal", &review_map, &claude).unwrap() else { panic!() };
        assert!(review.message().contains("(pm_delegate.py --role code-reviewer --cluster C-<ticket-group> --cwd <worktree> ...)"));
    }
}
