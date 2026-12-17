//! 압축 한도 기록 읽기 (Python `infra/conf_store.py` 의 `_ctx_record_entry`·`read_ctx_budget` 과 `domain/conf_schema.py` 의 ctx 몫).
//!
//! 적용 경로(R7-05)가 한 번 쓴 `.project_manager/.local/ctx-budget.json` 을 훅·상태 조회가 읽는다. 기록이 없거나 손상·옛 형식·
//! 도구 항목 없음·`local.conf` 입력과 다름이면 판정할 수 없다는 값(`CtxBudgetError`, 다시 적용하라는 글)이고, 기록을 읽지 못하는
//! OS 오류(자리가 폴더, 권한 없음, 중간이 파일)는 엔진 오류다. 값으로 쓰는 정수(E·P·두 경고 지점·두 비율)가 i64 를 넘으면 손상으로
//! 본다(Python 은 받는다, 설계 다른 동작 15). 안내 글의 명령 표기는 `pm config apply` 다(다른 동작 1). 안내 글에 넣는 바깥 값(기록 자리 경로,
//! `local.conf`·기록 입력 값, 세션·기록 모델 이름)은 `inflight_safe_text` 로 줄 경계를 접는다(Python 은 그대로 넣는다, 다른 동작 19).

use crate::fs::{read_text, FsError};
use pm_core::conf_schema::default_for;
use pm_core::ctx_recovery::{inflight_safe_text, CtxHarness, CtxThresholds};
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{loads, py_repr_value, JValue};
use std::path::{Path, PathBuf};

/// 기록의 홈 뿌리 기준 자리(`/` 마디).
pub const CTX_BUDGET_RELPATH: &str = ".project_manager/.local/ctx-budget.json";
/// 지금 형식 번호.
pub const CTX_BUDGET_SCHEMA: i64 = 5;
/// 기록 `inputs` 의 키(하네스 셋의 사용 한도, 세 비율).
pub const CTX_INPUT_KEYS: [&str; 6] = [
    "harness.claude.ctx_window_tokens",
    "harness.codex.ctx_window_tokens",
    "harness.opencode.ctx_window_tokens",
    "ctx.checkpoint_at_pct",
    "ctx.precompact_at_pct",
    "ctx.compact_at_pct",
];
/// 다시 적용 안내.
pub const CTX_RERUN: &str = "`pm config apply` 를 다시 실행하십시오";
/// 도구 항목의 양의 정수 칸.
const ENTRY_INTEGERS: [&str; 6] = ["W", "C", "E", "P", "checkpoint", "precompact"];
/// 값으로 쓰는(i64 안이어야 하는) 도구 항목 칸.
const ENTRY_VALUE_INTEGERS: [&str; 4] = ["E", "P", "checkpoint", "precompact"];
/// 모델 출처(basis) 키 집합 — Claude Code 조회·Codex 모델 목록·opencode 모델 목록(input 은 원본에 있을 때만).
const BASIS_FORMS: [&[&str]; 4] = [
    &["auto_compact_threshold", "model_window"],
    &["context_window", "max_context_window", "model_context_window", "percent"],
    &["context", "output", "source"],
    &["context", "input", "output", "source"],
];
/// null 을 받는 출처 키.
const BASIS_NULLABLE: [&str; 2] = ["max_context_window", "model_context_window"];
/// 글을 받는 출처 키.
const BASIS_TEXT_KEY: &str = "source";
/// 판정에 쓰는 비율 키(`inputs` 안).
const CHECKPOINT_KEY: &str = "ctx.checkpoint_at_pct";
const PRECOMPACT_KEY: &str = "ctx.precompact_at_pct";

/// 압축 한도 기록을 쓸 수 없다 — 글은 사람에게 보이는 사유(끝에 다시 적용 안내).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CtxBudgetError(pub String);

impl std::fmt::Display for CtxBudgetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 이 도구의 적용 한도 E·압축 지점 P·두 경고 지점(토큰)·두 비율·기록 모델·적용 시각과 세션 모델이 다를 때의 경고.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CtxBudget {
    pub e: i64,
    pub p: i64,
    pub checkpoint: i64,
    pub precompact: i64,
    pub thresholds: CtxThresholds,
    pub models: Vec<String>,
    pub applied_at: String,
    pub warning: Option<String>,
}

/// 홈 뿌리의 기록 자리.
pub fn ctx_budget_path(root: &Path) -> PathBuf {
    CTX_BUDGET_RELPATH.split('/').fold(root.to_path_buf(), |path, part| path.join(part))
}

/// `ctx_input_values(values)` — 여섯 키의 지금 값(없거나 빈 값은 엔진 기본값, 앞뒤 공백 뗌). 키 차례는 `CTX_INPUT_KEYS`.
pub fn ctx_input_values(values: &[(String, String)]) -> Vec<(String, String)> {
    CTX_INPUT_KEYS
        .iter()
        .map(|key| {
            let given = values.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value.as_str()).filter(|v| !v.is_empty());
            let value = given.or_else(|| default_for(key)).unwrap_or("None");
            (key.to_string(), py_strip(value).to_string())
        })
        .collect()
}

/// 양의 정수(bool 아님, 크기 무관) — Python `type(v) is int and v > 0`.
fn is_positive_int(value: Option<&JValue>) -> bool {
    match value {
        Some(JValue::Int(number)) => *number > 0,
        Some(JValue::BigInt(text)) => !text.starts_with('-'),
        _ => false,
    }
}

/// i64 안의 양의 정수.
fn positive_i64(value: Option<&JValue>) -> Option<i64> {
    match value {
        Some(JValue::Int(number)) if *number > 0 => i64::try_from(*number).ok(),
        _ => None,
    }
}

/// `re.fullmatch(r"[+-]?[0-9]+", value)`.
fn is_integer_text(value: &str) -> bool {
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn pairs(value: &JValue) -> Option<&[(String, JValue)]> {
    match value {
        JValue::Obj(pairs) => Some(pairs),
        _ => None,
    }
}

/// 모델 행 하나가 형식에 맞는가.
fn model_ok(model: &JValue) -> bool {
    let (Some(id), Some(provider)) = (model.get("id"), model.get("provider")) else { return false };
    if id.as_str().is_none() || provider.as_str().is_none() || !is_positive_int(model.get("C")) {
        return false;
    }
    let Some(basis) = model.get("basis").and_then(pairs) else { return false };
    let mut keys: Vec<&str> = basis.iter().map(|(key, _)| key.as_str()).collect();
    keys.sort_unstable();
    if !BASIS_FORMS.iter().any(|form| *form == keys.as_slice()) {
        return false;
    }
    basis.iter().all(|(key, value)| {
        is_positive_int(Some(value))
            || (key == BASIS_TEXT_KEY && value.as_str().is_some())
            || (*value == JValue::Null && BASIS_NULLABLE.contains(&key.as_str()))
    })
}

/// 도구 항목이 형식에 맞는가(값으로 쓰는 정수는 i64 안).
fn entry_ok(entry: &JValue) -> bool {
    let Some(JValue::Arr(models)) = entry.get("models") else { return false };
    !models.is_empty()
        && entry.get("settings").and_then(pairs).is_some()
        && ENTRY_INTEGERS.iter().all(|key| is_positive_int(entry.get(key)))
        && ENTRY_VALUE_INTEGERS.iter().all(|key| positive_i64(entry.get(key)).is_some())
        && models.iter().all(model_ok)
}

/// `inputs` 가 여섯 키의 정수 글이고 두 비율이 i64 안인가.
fn inputs_ok(inputs: &[(String, JValue)]) -> bool {
    let mut keys: Vec<&str> = inputs.iter().map(|(key, _)| key.as_str()).collect();
    keys.sort_unstable();
    let mut wanted = CTX_INPUT_KEYS;
    wanted.sort_unstable();
    keys == wanted
        && inputs.iter().all(|(_, value)| value.as_str().is_some_and(is_integer_text))
        && [CHECKPOINT_KEY, PRECOMPACT_KEY].iter().all(|key| ratio(inputs, key).is_some())
}

fn ratio(inputs: &[(String, JValue)], key: &str) -> Option<i64> {
    inputs.iter().find(|(name, _)| name == key)?.1.as_str()?.parse().ok()
}

/// `_ctx_record_entry(root, values, harness)` — (기록, 이 도구 항목). 판정할 수 없으면 안쪽 `Err`, 읽기 OS 오류는 바깥 `Err`.
pub fn ctx_record_entry(root: &Path, values: &[(String, String)], harness: CtxHarness) -> Result<Result<(JValue, JValue), CtxBudgetError>, EngineError> {
    let path = ctx_budget_path(root);
    let shown = inflight_safe_text(&crate::paths::display(&path));
    let damaged = || Ok(Err(CtxBudgetError(format!("압축 한도 기록 손상 ({shown}) — {CTX_RERUN}."))));
    let text = match read_text(&path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Err(CtxBudgetError(format!("압축 한도 기록이 없습니다 ({shown}) — {CTX_RERUN}."))));
        }
        Err(FsError::Decode(_)) => return damaged(),
        Err(error) => return Err(error.into()),
    };
    let Ok(record) = loads(&text) else { return damaged() };
    let schema = match record.get("schema") {
        Some(schema @ (JValue::Int(_) | JValue::BigInt(_))) if pairs(&record).is_some() => schema,
        _ => return damaged(),
    };
    if *schema != JValue::Int(i128::from(CTX_BUDGET_SCHEMA)) {
        return Ok(Err(CtxBudgetError(format!("이전 형식(schema {}) 압축 한도 기록입니다 — {CTX_RERUN}.", py_repr_value(schema)))));
    }
    let (Some(inputs), Some(harnesses)) = (record.get("inputs").and_then(pairs), record.get("harnesses").and_then(pairs)) else {
        return damaged();
    };
    if !inputs_ok(inputs) || record.get("applied_at").and_then(JValue::as_str).is_none() {
        return damaged();
    }
    let Some((_, entry)) = harnesses.iter().rev().find(|(name, _)| name == harness.as_str()) else {
        return Ok(Err(CtxBudgetError(format!("{} 압축 한도 기록이 없습니다 ({shown}) — {CTX_RERUN}.", harness.as_str()))));
    };
    if !entry_ok(entry) {
        return damaged();
    }
    let current = ctx_input_values(values);
    let window_key = format!("harness.{}.ctx_window_tokens", harness.as_str());
    let compared = std::iter::once(window_key.as_str()).chain(CTX_INPUT_KEYS[3..].iter().copied());
    let changed: Vec<String> = compared
        .filter_map(|key| {
            let recorded = inputs.iter().find(|(name, _)| name == key)?.1.as_str()?;
            let now = &current.iter().find(|(name, _)| name == key)?.1;
            (recorded != now).then(|| format!("{key} 기록 {} · 현재 {}", inflight_safe_text(recorded), inflight_safe_text(now)))
        })
        .collect();
    if !changed.is_empty() {
        return Ok(Err(CtxBudgetError(format!("local.conf 값이 적용 기록과 다릅니다 ({}) — {CTX_RERUN}.", changed.join(", ")))));
    }
    let entry = entry.clone();
    Ok(Ok((record, entry)))
}

/// `_ctx_budget_view(record, entry, harness, session_model)` — `ctx_record_entry` 가 확인한 기록과 항목의 값. 세션 모델이 기록 모델의 id 나
/// `provider/id` 와 다르면 값은 그대로 두고 경고를 싣는다.
pub fn ctx_budget_view(record: &JValue, entry: &JValue, harness: CtxHarness, session_model: Option<&str>) -> CtxBudget {
    let models: Vec<&JValue> = match entry.get("models") {
        Some(JValue::Arr(models)) => models.iter().collect(),
        _ => Vec::new(),
    };
    let text = |model: &JValue, key: &str| model.get(key).and_then(JValue::as_str).unwrap_or_default().to_string();
    let names: Vec<String> = models.iter().map(|model| text(model, "id")).collect();
    let qualified: Vec<String> = models.iter().map(|model| format!("{}/{}", text(model, "provider"), text(model, "id"))).collect();
    let warning = session_model.filter(|model| !names.iter().chain(&qualified).any(|name| name == model)).map(|model| {
        let recorded: Vec<String> = names.iter().map(|name| inflight_safe_text(name)).collect();
        format!("{} 모델이 바뀌었습니다 (기록 {} · 현재 {}) — {CTX_RERUN}.", harness.as_str(), recorded.join(", "), inflight_safe_text(model))
    });
    let checked = "ctx_record_entry 가 확인한 값";
    let value = |key: &str| positive_i64(entry.get(key)).expect(checked);
    let inputs = record.get("inputs").and_then(pairs).expect(checked);
    CtxBudget {
        e: value("E"),
        p: value("P"),
        checkpoint: value("checkpoint"),
        precompact: value("precompact"),
        thresholds: CtxThresholds {
            checkpoint_at_pct: ratio(inputs, CHECKPOINT_KEY).expect(checked),
            precompact_at_pct: ratio(inputs, PRECOMPACT_KEY).expect(checked),
        },
        models: names,
        applied_at: record.get("applied_at").and_then(JValue::as_str).expect(checked).to_string(),
        warning,
    }
}

/// `read_ctx_budget(root, values, harness, session_model)`.
pub fn read_ctx_budget(
    root: &Path,
    values: &[(String, String)],
    harness: CtxHarness,
    session_model: Option<&str>,
) -> Result<Result<CtxBudget, CtxBudgetError>, EngineError> {
    Ok(ctx_record_entry(root, values, harness)?.map(|(record, entry)| ctx_budget_view(&record, &entry, harness, session_model)))
}

#[cfg(test)]
pub(crate) mod testrecord {
    //! 시험 기록 — 측정 홈(`pm_import` 새 홈, 고정 모델 한도)이 쓴 기록과 같은 꼴.

    /// 세 하네스 E 200,000·비율 70/80/90 기록(값은 측정 홈 그대로, 시각만 고정).
    pub const RECORD: &str = r#"{
  "applied_at": "2026-12-10T20:00:00+00:00",
  "harnesses": {
    "claude": {"C": 200000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": 140000,
      "models": [{"C": 200000, "basis": {"auto_compact_threshold": 200000, "model_window": 200000}, "id": "fixture-model", "provider": "firstParty"}],
      "precompact": 160000, "settings": {"autoCompactWindow": 180000, "idleCompaction": false}},
    "codex": {"C": 200000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": 140000,
      "models": [{"C": 200000, "basis": {"context_window": 1000000, "max_context_window": null, "model_context_window": null, "percent": 100}, "id": "fixture-model", "provider": "openai"}],
      "precompact": 160000, "settings": {"model_auto_compact_token_limit": 180000}},
    "opencode": {"C": 200000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": 140000,
      "models": [{"C": 200000, "basis": {"context": 1000000, "output": 32000, "source": "fixture"}, "id": "glm-5.3:cloud", "provider": "ollama"}],
      "precompact": 160000, "settings": {"compaction.reserved": 20000}}
  },
  "inputs": {"ctx.checkpoint_at_pct": "70", "ctx.compact_at_pct": "90", "ctx.precompact_at_pct": "80",
    "harness.claude.ctx_window_tokens": "200000", "harness.codex.ctx_window_tokens": "200000", "harness.opencode.ctx_window_tokens": "200000"},
  "schema": 5
}"#;

    /// 홈 뿌리에 기록을 쓴다.
    pub fn install(root: &std::path::Path, text: &str) {
        let path = super::ctx_budget_path(root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::testrecord::{install, RECORD};
    use super::*;
    use crate::tempdir::TempDir;

    fn read(root: &Path, values: &[(&str, &str)], harness: CtxHarness, model: Option<&str>) -> Result<Result<CtxBudget, CtxBudgetError>, EngineError> {
        let values: Vec<(String, String)> = values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        read_ctx_budget(root, &values, harness, model)
    }

    fn refused(text: &str, values: &[(&str, &str)]) -> String {
        let d = TempDir::new();
        install(d.path(), text);
        read(d.path(), values, CtxHarness::Claude, Some("fixture-model")).unwrap().unwrap_err().0
    }

    fn damaged_text(d: &Path) -> String {
        format!("압축 한도 기록 손상 ({}) — `pm config apply` 를 다시 실행하십시오.", crate::paths::display(&ctx_budget_path(d)))
    }

    /// 측정 홈 기록의 값.
    #[test]
    fn reader_value_of_measured_record() {
        let d = TempDir::new();
        install(d.path(), RECORD);
        let budget = read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap();
        assert_eq!(
            budget,
            CtxBudget {
                e: 200_000,
                p: 180_000,
                checkpoint: 140_000,
                precompact: 160_000,
                thresholds: CtxThresholds { checkpoint_at_pct: 70, precompact_at_pct: 80 },
                models: vec!["fixture-model".into()],
                applied_at: "2026-12-10T20:00:00+00:00".into(),
                warning: None,
            }
        );
        assert_eq!(read(d.path(), &[], CtxHarness::Opencode, None).unwrap().unwrap().models, ["glm-5.3:cloud"]);
    }

    /// `test_t0943_reader_errors_name_the_apply_command` (펼침 8) — 부재·손상·옛 형식·도구 없음·입력 바뀜·출처 형식은 판정 불가 값이고
    /// 글은 `pm config apply` 를 말한다.
    #[test]
    fn reader_errors_name_the_apply_command() {
        let d = TempDir::new();
        let missing = read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap_err().0;
        assert_eq!(missing, format!("압축 한도 기록이 없습니다 ({}) — `pm config apply` 를 다시 실행하십시오.", crate::paths::display(&ctx_budget_path(d.path()))));
        let cases = [
            ("broken", "{".to_string(), vec![]),
            ("schema4", RECORD.replace("\"schema\": 5", "\"schema\": 4"), vec![]),
            ("tool", RECORD.replace("\"claude\": {", "\"claude-old\": {"), vec![]),
            ("window", RECORD.to_string(), vec![("harness.claude.ctx_window_tokens", "500000")]),
            ("ratio", RECORD.to_string(), vec![("ctx.compact_at_pct", "93")]),
            ("basis", RECORD.replace("{\"auto_compact_threshold\": 200000, \"model_window\": 200000}", "{}"), vec![]),
            ("basis-type", RECORD.replace("\"model_window\": 200000", "\"model_window\": \"200000\""), vec![]),
        ];
        for (name, text, values) in cases {
            let message = refused(&text, &values);
            assert!(message.ends_with("— `pm config apply` 를 다시 실행하십시오."), "{name}: {message}");
            assert!(!message.contains("pm_config.py"), "{name}");
        }
        assert_eq!(refused(&RECORD.replace("\"schema\": 5", "\"schema\": 4"), &[]), "이전 형식(schema 4) 압축 한도 기록입니다 — `pm config apply` 를 다시 실행하십시오.");
        assert!(refused(&RECORD.replace("\"claude\": {", "\"x\": {"), &[]).starts_with("claude 압축 한도 기록이 없습니다 ("));
    }

    /// `test_t0943_reader_session_model_mismatch_warns_and_keeps_budget` — 값은 그대로, `provider/id` 꼴은 같은 모델.
    #[test]
    fn reader_session_model_mismatch_warns_and_keeps_budget() {
        let d = TempDir::new();
        install(d.path(), RECORD);
        let warning = |harness, model| read(d.path(), &[], harness, Some(model)).unwrap().unwrap().warning;
        assert_eq!(warning(CtxHarness::Claude, "fixture-model"), None);
        assert_eq!(warning(CtxHarness::Claude, "firstParty/fixture-model"), None);
        assert_eq!(warning(CtxHarness::Opencode, "ollama/glm-5.3:cloud"), None);
        let other = read(d.path(), &[], CtxHarness::Claude, Some("other-model")).unwrap().unwrap();
        assert_eq!((other.e, other.p), (200_000, 180_000));
        assert_eq!(other.warning.as_deref(), Some("claude 모델이 바뀌었습니다 (기록 fixture-model · 현재 other-model) — `pm config apply` 를 다시 실행하십시오."));
        assert!(warning(CtxHarness::Opencode, "openrouter/glm-5.3:cloud").is_some());
    }

    /// 모델 바뀜 경고에 넣는 세션 모델과 기록 모델 이름은 줄 경계를 접는다(다른 동작 19) — 경고는 `py_splitlines` 로 한 줄이다.
    #[test]
    fn model_change_notice_stays_one_line() {
        let d = TempDir::new();
        install(d.path(), &RECORD.replacen("\"fixture-model\"", "\"fixture\\u2028## y\"", 1));
        for model in ["other\n## x", "other\u{2028}## x", "other\r\n## x"] {
            let warning = read(d.path(), &[], CtxHarness::Claude, Some(model)).unwrap().unwrap().warning.unwrap();
            assert_eq!(pm_pycompat::pyfmt::py_splitlines(&warning, false).len(), 1, "{warning:?}");
            assert!(warning.contains("(기록 fixture ## y · 현재 other ## x)"), "{warning:?}");
        }
    }

    /// `test_t0943_reader_accepts_every_basis_form` (펼침 2) — Codex 설정 창 null, opencode input 있음.
    #[test]
    fn reader_accepts_every_basis_form() {
        let claude_basis = "{\"auto_compact_threshold\": 200000, \"model_window\": 200000}";
        for basis in [
            r#"{"context_window": 272000, "max_context_window": null, "model_context_window": null, "percent": 95}"#,
            r#"{"context": 400000, "input": 272000, "output": 16000, "source": "models.dev 목록"}"#,
        ] {
            let d = TempDir::new();
            install(d.path(), &RECORD.replace(claude_basis, basis));
            assert_eq!(read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap().e, 200_000, "{basis}");
        }
        let d = TempDir::new();
        install(d.path(), &RECORD.replace(claude_basis, r#"{"context": 1, "output": null, "source": "x"}"#));
        assert_eq!(read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap_err().0, damaged_text(d.path()), "null 은 두 키에만");
    }

    /// 기록 자리가 폴더면 판정 불가 값이 아니라 엔진 오류다.
    #[test]
    fn record_place_is_folder_is_engine_error() {
        let d = TempDir::new();
        std::fs::create_dir_all(ctx_budget_path(d.path())).unwrap();
        let error = read(d.path(), &[], CtxHarness::Claude, None).unwrap_err();
        assert!(["IsADirectoryError", "PermissionError"].contains(&error.kind.as_str()), "{error:?}");
    }

    /// 중간 자리가 파일이면 Python 처럼 OS 가 주는 오류를 따른다 — Unix 는 `NotADirectoryError` 엔진 오류, Windows 는 경로 없음
    /// (`FileNotFoundError`)이라 기록 없음 값이다.
    #[test]
    fn record_parent_is_file_follows_the_os_error() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join(".project_manager")).unwrap();
        std::fs::write(d.path().join(".project_manager").join(".local"), "x").unwrap();
        let result = read(d.path(), &[], CtxHarness::Claude, None);
        if cfg!(windows) {
            assert!(result.unwrap().unwrap_err().0.starts_with("압축 한도 기록이 없습니다 ("));
        } else {
            assert_eq!(result.unwrap_err().kind, "NotADirectoryError");
        }
    }

    /// UTF-8 아님·BOM·JSON 아님·최상위 배열은 손상.
    #[test]
    fn unreadable_text_is_damaged() {
        let d = TempDir::new();
        for bytes in [&b"\xff{}"[..], "\u{feff}{}".as_bytes(), b"[1]", b"{\"schema\": 5", b""] {
            install(d.path(), "");
            std::fs::write(ctx_budget_path(d.path()), bytes).unwrap();
            assert_eq!(read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap_err().0, damaged_text(d.path()), "{bytes:?}");
        }
    }

    /// schema 가 bool·글·실수면 손상, 큰 정수는 옛 형식 글에 그 수.
    #[test]
    fn schema_shapes() {
        for schema in ["true", "\"5\"", "5.0", "null"] {
            let d = TempDir::new();
            install(d.path(), &RECORD.replace("\"schema\": 5", &format!("\"schema\": {schema}")));
            assert_eq!(read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap_err().0, damaged_text(d.path()), "{schema}");
        }
        let big = "123456789012345678901234567890123456789012";
        assert!(refused(&RECORD.replace("\"schema\": 5", &format!("\"schema\": {big}")), &[]).starts_with(&format!("이전 형식(schema {big})")));
    }

    /// inputs 는 여섯 키의 ASCII 정수 글이고 두 비율은 i64 안(다른 동작 15).
    #[test]
    fn inputs_must_be_six_integer_texts() {
        let base = "\"ctx.compact_at_pct\": \"90\"";
        for broken in [
            format!("{base}, \"extra\": \"1\""),
            "\"ctx.compact_at_pct\": 90".to_string(),
            "\"ctx.compact_at_pct\": \"9 0\"".to_string(),
            "\"ctx.compact_at_pct\": \"٩٠\"".to_string(),
            "\"ctx.compact_at_pct\": \"+\"".to_string(),
        ] {
            let d = TempDir::new();
            install(d.path(), &RECORD.replace(base, &broken));
            assert_eq!(read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap_err().0, damaged_text(d.path()), "{broken}");
        }
        let d = TempDir::new();
        let huge = "99999999999999999999";
        install(d.path(), &RECORD.replace("\"ctx.checkpoint_at_pct\": \"70\"", &format!("\"ctx.checkpoint_at_pct\": \"{huge}\"")));
        assert_eq!(read(d.path(), &[("ctx.checkpoint_at_pct", huge)], CtxHarness::Claude, None).unwrap().unwrap_err().0, damaged_text(d.path()));
        let signed = TempDir::new();
        install(signed.path(), &RECORD.replace("\"ctx.checkpoint_at_pct\": \"70\"", "\"ctx.checkpoint_at_pct\": \"+70\""));
        let budget = read(signed.path(), &[("ctx.checkpoint_at_pct", "+70")], CtxHarness::Claude, None).unwrap().unwrap();
        assert_eq!(budget.thresholds.checkpoint_at_pct, 70);
    }

    /// 도구 항목의 정수 칸은 양의 정수(bool·실수·0·음수 아님), 값으로 쓰는 칸은 i64 안.
    #[test]
    fn entry_integers_must_be_positive_ints() {
        let e = "\"E\": 200000, \"P\": 180000, \"W\": 200000, \"checkpoint\": 140000,\n      \"models\": [{\"C\": 200000, \"basis\": {\"auto";
        for value in ["0", "-1", "true", "200000.0", "99999999999999999999999"] {
            let d = TempDir::new();
            install(d.path(), &RECORD.replacen(e, &e.replacen("\"E\": 200000", &format!("\"E\": {value}"), 1), 1));
            assert_eq!(read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap_err().0, damaged_text(d.path()), "{value}");
        }
        let d = TempDir::new();
        install(d.path(), &RECORD.replacen("\"C\": 200000, \"E\"", "\"C\": 99999999999999999999999, \"E\"", 1));
        assert_eq!(read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap().e, 200_000, "값으로 쓰지 않는 C 는 큰 정수도 받는다");
    }

    /// 모델 행 — 빈 목록, 객체 아님, provider 없음, settings 객체 아님은 손상.
    #[test]
    fn model_rows_shapes() {
        let models = "\"models\": [{\"C\": 200000, \"basis\": {\"auto_compact_threshold\": 200000, \"model_window\": 200000}, \"id\": \"fixture-model\", \"provider\": \"firstParty\"}]";
        for broken in [
            "\"models\": []".to_string(),
            "\"models\": [1]".to_string(),
            models.replace(", \"provider\": \"firstParty\"", ""),
            models.replace("\"id\": \"fixture-model\"", "\"id\": 7"),
        ] {
            let d = TempDir::new();
            install(d.path(), &RECORD.replace(models, &broken));
            assert_eq!(read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap_err().0, damaged_text(d.path()), "{broken}");
        }
        let d = TempDir::new();
        install(d.path(), &RECORD.replace("\"settings\": {\"autoCompactWindow\": 180000, \"idleCompaction\": false}", "\"settings\": []"));
        assert_eq!(read(d.path(), &[], CtxHarness::Claude, None).unwrap().unwrap_err().0, damaged_text(d.path()));
    }

    /// 지금 값 — 없거나 빈 값은 엔진 기본값, 앞뒤 공백 뗌, 같은 키는 뒤 값.
    #[test]
    fn ctx_input_values_defaults_and_strip() {
        let values = vec![("ctx.checkpoint_at_pct".to_string(), " 75 ".to_string()), ("ctx.precompact_at_pct".to_string(), String::new()),
            ("harness.codex.ctx_window_tokens".to_string(), "1".to_string()), ("harness.codex.ctx_window_tokens".to_string(), "2".to_string())];
        let current = ctx_input_values(&values);
        let got: Vec<(&str, &str)> = current.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(got, [("harness.claude.ctx_window_tokens", "200000"), ("harness.codex.ctx_window_tokens", "2"), ("harness.opencode.ctx_window_tokens", "200000"),
            ("ctx.checkpoint_at_pct", "75"), ("ctx.precompact_at_pct", "80"), ("ctx.compact_at_pct", "90")]);
    }

    /// 입력 바뀜 글 — 이 하네스의 사용 한도와 세 비율만, 차례대로(다른 하네스 사용 한도는 보지 않는다).
    #[test]
    fn changed_detail_lists_each_key_in_order() {
        let message = refused(RECORD, &[("ctx.compact_at_pct", "93"), ("harness.claude.ctx_window_tokens", "500000"), ("harness.codex.ctx_window_tokens", "1")]);
        assert_eq!(message, "local.conf 값이 적용 기록과 다릅니다 (harness.claude.ctx_window_tokens 기록 200000 · 현재 500000, ctx.compact_at_pct 기록 90 · 현재 93) — `pm config apply` 를 다시 실행하십시오.");
    }

    /// 형식 확인 뒤의 값 함수는 R7-05 가 같은 항목으로 부른다 — 기록 항목에서 바로 만든 값이 읽기 값과 같다.
    #[test]
    fn view_of_checked_entry_equals_reader() {
        let d = TempDir::new();
        install(d.path(), RECORD);
        let (record, entry) = ctx_record_entry(d.path(), &[], CtxHarness::Codex).unwrap().unwrap();
        assert_eq!(ctx_budget_view(&record, &entry, CtxHarness::Codex, Some("x")), read(d.path(), &[], CtxHarness::Codex, Some("x")).unwrap().unwrap());
        assert!(CTX_RERUN.contains("pm config apply") && !CTX_RERUN.contains(".py"));
    }
}
