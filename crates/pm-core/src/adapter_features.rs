//! 어댑터 설정 기능 표 (Python `app/adapter_report.py` 의 `ADAPTER_FEATURE_*`, `AdapterFeature`, `_document_key_value`,
//! `_feature_value_summary`, `_feature_verdict`, `_hook_event_units`, `_provider_without_model_limits`, `_adapter_feature_rows`).
//!
//! 판정은 원값을 Python `==`(`py_eq`)로 견주고, 표에 싣는 값은 요약이다(배열·객체는 원소 수, 그 밖은 값 그대로). 훅 행은 이벤트마다
//! `"{matcher}:{스크립트}[ 인자…]"` 단위의 정렬·겹침 없는 목록이다. 훅 명령을 나누지 못하면 오류다(D8).

use crate::adapter_documents::{hook_event_commands, hook_script_and_arguments, split_hook_command, AdapterDocError};
use crate::adapter_specs::settings_keys;
use crate::hook_set_rules::{entrypoint_is_present, expected_entrypoints, feature_unit, hook_set_for_config, hook_units, Entrypoint};
use pm_pycompat::pyjson::{py_eq, py_str_value, py_truthy, JValue};
use std::collections::{BTreeMap, BTreeSet};

pub const FEATURE_SAME: &str = "same";
pub const FEATURE_MISSING: &str = "missing";
pub const FEATURE_DIFFERS: &str = "differs";
pub const FEATURE_RETIRED: &str = "retired";

/// 비교 전에 모델 `limit` 을 빼는 자리(`_ADAPTER_FEATURE_MANAGED_FILTERS`).
const PROVIDER_FILTER: (&str, &str) = (".opencode/opencode.jsonc", "provider");
const MODEL_LIMIT_KEY: &str = "limit";
const MODELS_KEY: &str = "models";
const HOOKS_ROW_PREFIX: &str = "hooks.";

/// 기능 표 한 행. `project`·`latest` 는 요약(없으면 None).
#[derive(Clone, Debug, PartialEq)]
pub struct AdapterFeature {
    pub name: String,
    pub project: Option<JValue>,
    pub latest: Option<JValue>,
    pub verdict: &'static str,
}

/// `_document_key_value(document, dotted)` — 점 경로로 객체만 따라 내려간다.
fn document_key_value<'a>(document: &'a JValue, dotted: &str) -> Option<&'a JValue> {
    dotted.split('.').try_fold(document, |node, part| match node {
        JValue::Obj(_) => node.get(part),
        _ => None,
    })
}

/// `_feature_value_summary(value)`.
fn summary(value: &JValue) -> JValue {
    match value {
        JValue::Arr(items) => JValue::Int(items.len() as i128),
        JValue::Obj(pairs) => JValue::Int(pairs.len() as i128),
        other => other.clone(),
    }
}

/// `_feature_verdict` — 양쪽 다 없으면 None.
fn verdict(project: Option<&JValue>, latest: Option<&JValue>, same: impl Fn(&JValue, &JValue) -> bool) -> Option<&'static str> {
    match (project, latest) {
        (None, None) => None,
        (None, Some(_)) => Some(FEATURE_MISSING),
        (Some(_), None) => Some(FEATURE_RETIRED),
        (Some(left), Some(right)) if same(left, right) => Some(FEATURE_SAME),
        _ => Some(FEATURE_DIFFERS),
    }
}

/// `_provider_without_model_limits` — 모델의 `limit` 을 지우고 빈 모델·`models`·provider·`provider` 를 차례로 지운다.
fn provider_without_model_limits(value: Option<&JValue>) -> Option<JValue> {
    let Some(JValue::Obj(providers)) = value else { return value.cloned() };
    let mut kept = Vec::new();
    for (name, provider) in providers {
        let mut provider = provider.clone();
        if let (JValue::Obj(fields), Some(JValue::Obj(models))) = (&provider, provider.get(MODELS_KEY)) {
            let mut kept_models = Vec::new();
            for (model_name, model) in models {
                let model = match model {
                    JValue::Obj(entries) => {
                        let entries: Vec<(String, JValue)> = entries.iter().filter(|(key, _)| key != MODEL_LIMIT_KEY).cloned().collect();
                        if entries.is_empty() {
                            continue;
                        }
                        JValue::Obj(entries)
                    }
                    other => other.clone(),
                };
                kept_models.push((model_name.clone(), model));
            }
            let mut fields: Vec<(String, JValue)> = fields.iter().filter(|(key, _)| key != MODELS_KEY).cloned().collect();
            if !kept_models.is_empty() {
                fields.push((MODELS_KEY.to_string(), JValue::Obj(kept_models)));
            }
            if fields.is_empty() {
                continue;
            }
            provider = JValue::Obj(fields);
        }
        kept.push((name.clone(), provider));
    }
    (!kept.is_empty()).then_some(JValue::Obj(kept))
}

/// 그 설정의 훅 세트 하네스와 기대 진입점(최신 문서 = 출하본에서 뽑는다). 훅 세트가 아닌 설정은 빈 목록.
fn expected_for(relpath: &str, latest: &JValue) -> (&'static str, Vec<Entrypoint>) {
    match hook_set_for_config(relpath) {
        Some(spec) => (spec.harness, expected_entrypoints(&hook_units(latest), spec.harness)),
        None => ("", Vec::new()),
    }
}

/// `_hook_event_units(document, entrypoints)` — 이벤트 → 단위 집합(문서에 있는 이벤트는 단위가 없어도 든다). 기대 진입점 가운데 문서에
/// 있는 것은 `feature_unit` 단위를 더한다(셸 한 줄 명령은 argv 나누기로 실행 파일을 뽑지 못한다).
fn hook_event_units(
    relpath: &str,
    document: &JValue,
    harness: &str,
    entrypoints: &[Entrypoint],
) -> Result<BTreeMap<String, BTreeSet<String>>, AdapterDocError> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (event, commands) in hook_event_commands(document) {
        let mut units = BTreeSet::new();
        for (matcher, command) in commands {
            let tokens = split_hook_command(&command).map_err(|error| AdapterDocError::HookCommand {
                relpath: relpath.to_string(),
                event: event.clone(),
                detail: error.to_string(),
            })?;
            let (script, arguments) = hook_script_and_arguments(&tokens);
            let Some(script) = script else { continue };
            let matcher = if py_truthy(&matcher) { py_str_value(Some(&matcher)) } else { String::new() };
            let unit = format!("{matcher}:{script}");
            units.insert(if arguments.is_empty() { unit } else { format!("{unit} {}", arguments.join(" ")) });
        }
        out.insert(event, units);
    }
    let units = hook_units(document);
    for entrypoint in entrypoints {
        if entrypoint_is_present(&units, harness, entrypoint) {
            out.entry(entrypoint.event.clone()).or_default().insert(feature_unit(entrypoint, harness));
        }
    }
    Ok(out)
}

/// `_adapter_feature_rows(relpath, project, latest)` — 선언 설정 키 행 뒤에 훅 이벤트 행(이름 차례).
pub fn feature_rows(relpath: &str, project: &JValue, latest: &JValue) -> Result<Vec<AdapterFeature>, AdapterDocError> {
    let mut rows = Vec::new();
    for key in settings_keys(relpath) {
        let (mut project_value, mut latest_value) =
            (document_key_value(project, key).cloned(), document_key_value(latest, key).cloned());
        if (relpath, *key) == PROVIDER_FILTER {
            project_value = provider_without_model_limits(project_value.as_ref());
            latest_value = provider_without_model_limits(latest_value.as_ref());
        }
        if let Some(verdict) = verdict(project_value.as_ref(), latest_value.as_ref(), py_eq) {
            rows.push(AdapterFeature {
                name: key.to_string(),
                project: project_value.as_ref().map(summary),
                latest: latest_value.as_ref().map(summary),
                verdict,
            });
        }
    }
    let (harness, entrypoints) = expected_for(relpath, latest);
    let project_events = hook_event_units(relpath, project, harness, &entrypoints)?;
    let mut latest_events = hook_event_units(relpath, latest, harness, &entrypoints)?;
    for entrypoint in &entrypoints {
        latest_events.entry(entrypoint.event.clone()).or_default().insert(feature_unit(entrypoint, harness));
    }
    let events: BTreeSet<&String> = project_events.keys().chain(latest_events.keys()).collect();
    for event in events {
        let (project_units, latest_units) = (project_events.get(event), latest_events.get(event));
        let joined = |units: &BTreeSet<String>| JValue::Str(units.iter().cloned().collect::<Vec<_>>().join(", "));
        let as_json = |units: Option<&BTreeSet<String>>| units.map(joined);
        let (project_json, latest_json) = (as_json(project_units), as_json(latest_units));
        if let Some(verdict) = verdict(project_json.as_ref(), latest_json.as_ref(), |left, right| left == right) {
            rows.push(AdapterFeature { name: format!("{HOOKS_ROW_PREFIX}{event}"), project: project_json, latest: latest_json, verdict });
        }
    }
    Ok(rows)
}

/// 거리 — same 이 아닌 행 수.
pub fn feature_distance(rows: &[AdapterFeature]) -> usize {
    rows.iter().filter(|row| row.verdict != FEATURE_SAME).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::loads;

    fn rows(relpath: &str, project: &str, latest: &str) -> Vec<(String, Option<JValue>, Option<JValue>, &'static str)> {
        feature_rows(relpath, &loads(project).unwrap(), &loads(latest).unwrap())
            .unwrap()
            .into_iter()
            .map(|row| (row.name, row.project, row.latest, row.verdict))
            .collect()
    }

    /// provider limit 빼기, 네 판정(길이만 같은 allowlist 는 differs), 요약 값, 훅 단위(matcher·인자), 최신 쪽(출하본)에서 뽑은 진입점 단위, 거리.
    #[test]
    fn rows_verdicts_and_hook_units() {
        let found = rows(
            ".claude/settings.json",
            r#"{"env": {"a": 1}, "permissions": {"allow": ["x", "y"]}, "statusLine": "s", "autoCompactEnabled": false,
                "hooks": {"Stop": [{"hooks": [{"command": "bash ./.claude/s.sh --a"}]}], "PreToolUse": [{"matcher": "Bash", "hooks": [{"command": "x.sh"}]}]}}"#,
            r#"{"env": {"a": 1}, "permissions": {"allow": ["x", "z"], "deny": []}, "autoCompactEnabled": 0,
                "hooks": {"PreToolUse": [{"matcher": "*", "hooks": [{"command": "\"${CLAUDE_PROJECT_DIR}/.project_manager/bin/pm\" --home \"${CLAUDE_PROJECT_DIR}\" hook claude ctx"}]}]}}"#,
        );
        let latest_pre_tool = "*:.project_manager/bin/pm --home ${CLAUDE_PROJECT_DIR} hook claude ctx, *:.project_manager/bin/pm hook claude ctx";
        let int = |value: i128| Some(JValue::Int(value));
        assert_eq!(
            found,
            vec![
                ("autoCompactEnabled".into(), Some(JValue::Bool(false)), int(0), FEATURE_SAME),
                ("env".into(), int(1), int(1), FEATURE_SAME),
                ("permissions.allow".into(), int(2), int(2), FEATURE_DIFFERS),
                ("permissions.deny".into(), None, int(0), FEATURE_MISSING),
                ("statusLine".into(), Some(JValue::Str("s".into())), None, FEATURE_RETIRED),
                ("hooks.PreToolUse".into(), Some(JValue::Str("Bash:x.sh".into())), Some(JValue::Str(latest_pre_tool.into())), FEATURE_DIFFERS),
                ("hooks.Stop".into(), Some(JValue::Str(":.claude/s.sh --a".into())), None, FEATURE_RETIRED),
            ]
        );
        let provider = rows(
            ".opencode/opencode.jsonc",
            r#"{"provider": {"p": {"models": {"m": {"limit": {"input": 1}}}}}}"#,
            r#"{"provider": {"p": {"models": {"m": {"limit": {"input": 9}, "name": "n"}}}}}"#,
        );
        assert_eq!(provider, vec![("provider".into(), None, int(1), FEATURE_MISSING)]);
        let rows = feature_rows(".claude/settings.json", &loads("{}").unwrap(), &loads(r#"{"statusLine": "s"}"#).unwrap()).unwrap();
        assert_eq!(feature_distance(&rows), 1);
        let broken = feature_rows(".claude/settings.json", &loads(r#"{"hooks": {"Stop": [{"hooks": [{"command": "a 'b"}]}]}}"#).unwrap(), &loads("{}").unwrap());
        assert_eq!(
            broken.unwrap_err().to_string(),
            "어댑터 config 를 풀지 못했다: .claude/settings.json (hooks.Stop 훅 명령: No closing quotation)"
        );
    }
}
