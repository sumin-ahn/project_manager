//! 위임 모델 설정 점검 (Python `domain/model_lint.py`): developer(보통·hard)와 code-reviewer 가 같은 모델로 풀리면(별칭
//! 교차 포함) 경고 한 줄. 막지 않는다.

use crate::conf_schema::get;
use pm_pycompat::pyfmt::py_strip;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// 별칭 표 키 앞머리 — `delegate.model_alias.<이름> = m1, m2, …`.
const MODEL_ALIAS_PREFIX: &str = "delegate.model_alias.";
/// (티어, 라벨) — 보는 순서.
const DEVELOPER_TIERS: [(bool, &str); 2] = [(false, "developer"), (true, "developer.hard")];

fn member_separator() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[,\s]+").expect("고정 정규식"))
}

/// `_lint_role_model` — 설정 키만 읽는다. 없거나 빈 값은 None.
fn role_model(conf: &[(String, String)], role: &str, hard: bool) -> Option<String> {
    let key = format!("delegate.{role}{}.model", if hard { ".hard" } else { "" });
    let model = py_strip(get(conf, &key).unwrap_or("")).to_string();
    (!model.is_empty()).then_some(model)
}

/// `_lint_alias_sets` — 모델 → 그 모델이 속한 별칭 이름 집합.
fn alias_sets(conf: &[(String, String)]) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (key, value) in conf {
        let Some(alias) = key.strip_prefix(MODEL_ALIAS_PREFIX) else { continue };
        let alias = py_strip(alias);
        if alias.is_empty() {
            continue;
        }
        for member in member_separator().split(value) {
            let member = py_strip(member);
            if !member.is_empty() {
                out.entry(member.to_string()).or_default().insert(alias.to_string());
            }
        }
    }
    out
}

/// `_lint_models_match` — 같은 글이거나 별칭 집합이 겹치는가.
fn models_match(a: &str, b: &str, aliases: &BTreeMap<String, BTreeSet<String>>) -> bool {
    if a == b {
        return true;
    }
    match (aliases.get(a), aliases.get(b)) {
        (Some(sa), Some(sb)) => !sa.is_disjoint(sb),
        _ => false,
    }
}

/// `lint_same_model(conf)` — (라벨, 글) 경고 목록. reviewer 나 developer 티어가 설정되지 않았으면 그 자리는 건너뛴다.
pub fn lint_same_model(conf: &[(String, String)]) -> Vec<(String, String)> {
    let Some(reviewer) = role_model(conf, "code-reviewer", false) else { return Vec::new() };
    let aliases = alias_sets(conf);
    let mut findings = Vec::new();
    for (hard, label) in DEVELOPER_TIERS {
        let Some(dev) = role_model(conf, "developer", hard) else { continue };
        if models_match(&dev, &reviewer, &aliases) {
            let via = if dev != reviewer { " (alias 경유)" } else { "" };
            findings.push((
                format!("delegate.{label}/code-reviewer"),
                format!(
                    "delegate.{label}(model={dev}) 와 delegate.code-reviewer(model={reviewer}) 가 같은 모델로 해소됩니다{via} — 위임은 매번 새 세션이라 전사 공유가 없어 generate≠evaluate 자체는 성립하지만, 모델이 다르면 같은 맹점을 공유하지 않아 검출력이 는다. 선택 가능하면 서로 다른 모델을 권장한다(모델 선택이 제약된 구성도 정상·하네스 무관·never-block)."
                ),
            ));
        }
    }
    findings
}
