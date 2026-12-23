//! 하네스 설정 반영의 순수 규칙 (Python `app/harness_ctx.py` 의 규칙 표·값 검사·기록 항목 계산·목표값·지울 키·경로 표기·같음 규칙·문서
//! 합치기·opencode 대상 모델·객체 자리·출처 한 줄·기록 문서·편집 결과 확인, R7-05 설계 4.1·4.2·5장).
//!
//! 파일·프로세스를 건드리지 않는다. 조회(Claude 두 조회, Codex 앱 서버, opencode 모델 목록)와 읽기·쓰기는 pm-infra `harness_ctx` 가 한다.
//! 옮기지 않는 것(설계 2.3절): 옛 키 갈래(C1), 조회 행 꼴·대상 일치 검사(C4, 조회 함수가 형으로 돌려준다 — `C ≤ 0` 검사만 남긴다).
//! i128 을 넘는 정수는 양의 정수로 보지 않는다(설계 D10).

pub use crate::ctx_recovery::CtxHarness;
use crate::ctx_recovery::CtxThresholds;
use crate::conf_schema::default_for;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{py_eq, JValue};
use std::fmt;

/// 추적 설정 파일 — 하네스 차례(규칙 표 차례). 하네스 설치 판정과 어댑터 설정 채널의 키다.
pub const HARNESS_CTX_FILES: [(CtxHarness, &str); 3] = [
    (CtxHarness::Claude, ".claude/settings.json"),
    (CtxHarness::Codex, ".codex/config.toml"),
    (CtxHarness::Opencode, ".opencode/opencode.jsonc"),
];
/// Claude Code `autoCompactWindow` 가 받는 범위(`claude --help` 의 "100k~1M tokens").
pub const CLAUDE_AUTO_COMPACT_WINDOW_RANGE: (i128, i128) = (100_000, 1_000_000);
/// Codex 압축 지점 상한 — 실효 창 대비 %.
pub const CODEX_COMPACT_LIMIT_PCT: i128 = 90;
/// opencode 2.x 가 한 요청에 청하는 출력 상한의 최댓값.
pub const OPENCODE_OUTPUT_TOKEN_MAX: i128 = 256_000;
/// opencode 모델 행의 출처 글.
pub const OPENCODE_LISTING_SOURCE: &str = "opencode 모델 목록";
/// 압축 한도 기록 형식 번호(R7-04 `CTX_BUDGET_SCHEMA` 와 같다).
pub const CTX_BUDGET_SCHEMA: i128 = 5;
/// PC 전용 파일이 아직 없을 때 관리 키를 넣기 시작하는 빈 문서.
pub const EMPTY_LOCAL_SETTINGS: &str = "{\n}\n";
const RATIO_KEYS: [&str; 3] = ["ctx.checkpoint_at_pct", "ctx.precompact_at_pct", "ctx.compact_at_pct"];
const WINDOW_SUFFIX: &str = "ctx_window_tokens";
const PERCENT_SCALE: i128 = 100;

/// 하네스 하나의 반영 규칙.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CtxRule {
    pub harness: CtxHarness,
    /// 위반 글의 하네스 이름.
    pub label: &'static str,
    /// 추적 설정 파일.
    pub tracked: &'static str,
    /// PC 값을 쓰는 PC 전용 파일.
    pub local: Option<&'static str>,
    /// 모델마다 `limit.input` 을 쓰는가(opencode).
    pub model_limits: bool,
}

const RULES: [CtxRule; 3] = [
    CtxRule { harness: CtxHarness::Claude, label: "Claude Code", tracked: ".claude/settings.json", local: Some(".claude/settings.local.json"), model_limits: false },
    CtxRule { harness: CtxHarness::Codex, label: "Codex", tracked: ".codex/config.toml", local: None, model_limits: false },
    CtxRule { harness: CtxHarness::Opencode, label: "opencode", tracked: ".opencode/opencode.jsonc", local: Some(".opencode/opencode.json"), model_limits: true },
];

/// 그 하네스의 반영 규칙.
pub fn rule(harness: CtxHarness) -> &'static CtxRule {
    RULES.iter().find(|rule| rule.harness == harness).expect("규칙 표는 하네스 셋을 모두 갖는다")
}

/// 문서에 쓰는 값 — 정수 또는 `false`/`true`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CtxValue {
    Int(i128),
    Bool(bool),
}

impl CtxValue {
    /// `json.dumps(value)` — 문서에 쓰는 글.
    pub fn literal(self) -> String {
        match self {
            CtxValue::Int(number) => number.to_string(),
            CtxValue::Bool(flag) => flag.to_string(),
        }
    }

    pub fn to_json(self) -> JValue {
        match self {
            CtxValue::Int(number) => JValue::Int(number),
            CtxValue::Bool(flag) => JValue::Bool(flag),
        }
    }
}

/// 모델 가용 한도의 출처.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Basis {
    Claude { model_window: i128, auto_compact_threshold: i128 },
    Codex { context_window: i128, max_context_window: Option<i128>, model_context_window: Option<i128>, percent: i128 },
    Opencode { context: i128, output: i128, input: Option<i128> },
}

/// 조회 행 하나 — 모델 id, provider, 가용 한도 C, 출처.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRow {
    pub id: String,
    pub provider: String,
    pub c: i128,
    pub basis: Basis,
}

/// 도구 기록 항목 — 모델 행·W·C·E·P·경고 지점·관리 키 값(경로 표기 → 값, 계획이 채운다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CtxEntry {
    pub models: Vec<ModelRow>,
    pub w: i128,
    pub c: i128,
    pub e: i128,
    pub p: i128,
    pub checkpoint: i128,
    pub precompact: i128,
    pub settings: Vec<(String, CtxValue)>,
}

/// 반영할 수 없다 — 위반 전부와 쓰기 단계에서 이미 바꾼 파일.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessCtxError {
    pub violations: Vec<String>,
    pub written: Vec<String>,
}

impl HarnessCtxError {
    pub fn new(violations: Vec<String>) -> Self {
        HarnessCtxError { violations, written: Vec::new() }
    }

    pub fn one(violation: impl Into<String>) -> Self {
        HarnessCtxError::new(vec![violation.into()])
    }
}

impl fmt::Display for HarnessCtxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.written.is_empty() {
            f.write_str("사용 한도·압축 비율을 하네스 설정 파일에 반영하지 않았습니다")?;
        } else {
            write!(f, "사용 한도·압축 비율을 {} 에 반영한 뒤 멈췄습니다", self.written.join(", "))?;
        }
        f.write_str(" — 아래를 고친 뒤 다시 실행하십시오.")?;
        for violation in &self.violations {
            write!(f, "\n  - {violation}")?;
        }
        Ok(())
    }
}

/// 값 목록에서 마지막 같은 키의 값.
fn raw_value<'v>(values: &'v [(String, String)], key: &str) -> Option<&'v str> {
    values.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

fn is_default(values: &[(String, String)], key: &str) -> bool {
    raw_value(values, key).is_none_or(|raw| py_strip(raw).is_empty())
}

/// `_harness_ctx_value` — conf 값(비었거나 없으면 엔진 기본값, 앞뒤 공백 뗌).
pub fn ctx_value(values: &[(String, String)], key: &str) -> String {
    match raw_value(values, key).map(py_strip).filter(|raw| !raw.is_empty()) {
        Some(raw) => raw.to_string(),
        None => default_for(key).unwrap_or_default().to_string(),
    }
}

fn shown(values: &[(String, String)], key: &str, value: &str) -> String {
    format!("`{key}={value}`{}", if is_default(values, key) { "(기본값)" } else { "" })
}

/// 정수 표기(부호 허용·ASCII 숫자) — 표기가 맞으면 Some, 그 안에 i128 을 넘으면 Err(글).
fn integer(text: &str) -> Option<Result<i128, ()>> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(text.parse::<i128>().map_err(|_| ()))
}

/// 사용 한도 키 이름.
pub fn window_key(harness: CtxHarness) -> String {
    format!("harness.{}.{WINDOW_SUFFIX}", harness.as_str())
}

/// `is_harness_ctx_input_key` — 비율 셋과 등록 하네스의 사용 한도.
pub fn is_input_key(key: &str) -> bool {
    RATIO_KEYS.contains(&key) || CtxHarness::ALL.iter().any(|harness| window_key(*harness) == key)
}

/// `validate_harness_ctx` — 위반을 모두 모아 한 번에. `present` 는 설정 파일이 있는 하네스.
pub fn validate(values: &[(String, String)], present: &[CtxHarness]) -> Result<(), HarnessCtxError> {
    let mut violations = Vec::new();
    let mut ratios: Vec<(&str, Option<i128>)> = Vec::new();
    for key in RATIO_KEYS {
        let text = ctx_value(values, key);
        match integer(&text) {
            None => {
                violations.push(format!("{} 는 정수가 아닙니다.", shown(values, key, &text)));
                ratios.push((key, None));
            }
            Some(Err(())) => {
                violations.push(format!("{} 는 0 보다 크고 100 보다 작아야 합니다.", shown(values, key, &text)));
                ratios.push((key, None));
            }
            Some(Ok(number)) => {
                if !(0 < number && number < PERCENT_SCALE) {
                    violations.push(format!("{} 는 0 보다 크고 100 보다 작아야 합니다.", shown(values, key, &number.to_string())));
                }
                ratios.push((key, Some(number)));
            }
        }
    }
    for pair in ratios.windows(2) {
        if let [(low_key, Some(low)), (high_key, Some(high))] = pair {
            if low >= high {
                violations.push(format!(
                    "{} 는 {} 보다 작아야 합니다 (중간 기록 권고 < 압축 임박 경고 < 압축).",
                    shown(values, low_key, &low.to_string()),
                    shown(values, high_key, &high.to_string())
                ));
            }
        }
    }
    for (harness, _) in HARNESS_CTX_FILES {
        if !present.contains(&harness) {
            continue;
        }
        let key = window_key(harness);
        let text = ctx_value(values, &key);
        if !matches!(integer(&text), Some(Ok(window)) if window > 0) {
            violations.push(format!("{} 는 양의 정수여야 합니다.", shown(values, &key, &text)));
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(HarnessCtxError::new(violations))
    }
}

/// 검사를 지난 값의 정수(검사 뒤에만 부른다 — 아니면 0).
fn checked_integer(values: &[(String, String)], key: &str) -> i128 {
    integer(&ctx_value(values, key)).and_then(Result::ok).unwrap_or_default()
}

/// conf 의 두 경고 비율. 틀린 비율은 `validate` 의 오류다.
pub fn thresholds(values: &[(String, String)]) -> Result<CtxThresholds, HarnessCtxError> {
    validate(values, &[])?;
    let [checkpoint_at_pct, precompact_at_pct, _] = RATIO_KEYS.map(|key| checked_integer(values, key) as i64);
    Ok(CtxThresholds { checkpoint_at_pct, precompact_at_pct })
}

/// `_harness_ctx_entry` 의 계산 — 하네스 C 는 행 C 의 최솟값, E = min(W, C), P·두 경고 지점은 내림. 행의 C 가 양수가 아니면 형식 위반이다.
/// 설정 형식 범위 검사(Claude 창 범위·확인 조회, Codex 90%)는 부르는 쪽이 이어서 한다.
pub fn entry(harness: CtxHarness, values: &[(String, String)], rows: Vec<ModelRow>) -> Result<CtxEntry, HarnessCtxError> {
    let label = rule(harness).label;
    if rows.is_empty() || rows.iter().any(|row| row.c <= 0) {
        return Err(HarnessCtxError::one(format!("{label} 모델 한도 조회 결과의 형식이 맞지 않습니다.")));
    }
    let w = checked_integer(values, &window_key(harness));
    let [checkpoint_at, precompact_at, compact_at] = RATIO_KEYS.map(|key| checked_integer(values, key));
    let c = rows.iter().map(|row| row.c).min().unwrap_or_default();
    let e = w.min(c);
    Ok(CtxEntry {
        models: rows,
        w,
        c,
        e,
        p: e * compact_at / PERCENT_SCALE,
        checkpoint: e * checkpoint_at / PERCENT_SCALE,
        precompact: e * precompact_at / PERCENT_SCALE,
        settings: Vec::new(),
    })
}

/// `_ctx_claude_window` — autoCompactWindow = P + d(d = 기본 창 조회의 모델 창 − 압축 기준).
pub fn claude_window(entry: &CtxEntry) -> i128 {
    match entry.models.first().map(|row| &row.basis) {
        Some(Basis::Claude { model_window, auto_compact_threshold }) => entry.p + model_window - auto_compact_threshold,
        _ => entry.p,
    }
}

/// Claude 창이 받는 범위인가 — 아니면 위반(확인 조회 앞).
pub fn check_claude_range(entry: &CtxEntry) -> Result<i128, HarnessCtxError> {
    let window = claude_window(entry);
    let (low, high) = CLAUDE_AUTO_COMPACT_WINDOW_RANGE;
    if !(low <= window && window <= high) {
        return Err(HarnessCtxError::one(format!(
            "Claude Code autoCompactWindow {window}(압축 지점 {} + 압축 예약 {})은 {low}~{high} 이어야 합니다 — 사용 한도나 압축 비율을 조정하십시오.",
            entry.p,
            window - entry.p
        )));
    }
    Ok(window)
}

/// 확인 조회의 압축 기준이 P 인가.
pub fn check_claude_confirm(entry: &CtxEntry, window: i128, threshold: i128) -> Result<(), HarnessCtxError> {
    if threshold == entry.p {
        return Ok(());
    }
    Err(HarnessCtxError::one(format!(
        "Claude Code 확인 조회: autoCompactWindow {window} 의 압축 기준이 {threshold} 로 압축 지점 {} 와 다릅니다 (CLAUDE_AUTOCOMPACT_PCT_OVERRIDE 같은 환경 설정을 확인하십시오).",
        entry.p
    )))
}

/// `_ctx_codex_window` — 설정 model_context_window(없으면 모델 창)를 모델 최대 창으로 자른 값.
pub fn codex_window(basis: &Basis) -> i128 {
    match basis {
        Basis::Codex { context_window, max_context_window, model_context_window, .. } => {
            let window = model_context_window.unwrap_or(*context_window);
            max_context_window.map_or(window, |maximum| window.min(maximum))
        }
        _ => 0,
    }
}

/// `_ctx_codex_check` — Codex 압축 지점은 실효 창의 90% 이하.
pub fn check_codex(entry: &CtxEntry) -> Result<(), HarnessCtxError> {
    let window = entry.models.first().map_or(0, |row| codex_window(&row.basis));
    let limit = window * CODEX_COMPACT_LIMIT_PCT / PERCENT_SCALE;
    if entry.p > limit {
        return Err(HarnessCtxError::one(format!(
            "Codex 압축 지점 {} 은 실효 창의 {CODEX_COMPACT_LIMIT_PCT}%({limit}) 이하여야 합니다 — 압축 비율을 낮추십시오.",
            entry.p
        )));
    }
    Ok(())
}

/// 관리 키 경로와 값.
pub type KeyTargets = Vec<(Vec<String>, CtxValue)>;

fn file_targets<'t>(targets: &'t mut Vec<(&'static str, KeyTargets)>, relpath: &'static str) -> usize {
    match targets.iter().position(|(name, _)| *name == relpath) {
        Some(index) => index,
        None => {
            targets.push((relpath, Vec::new()));
            targets.len() - 1
        }
    }
}

fn set_target(keys: &mut KeyTargets, path: Vec<String>, value: CtxValue) {
    match keys.iter_mut().find(|(existing, _)| *existing == path) {
        Some(slot) => slot.1 = value,
        None => keys.push((path, value)),
    }
}

fn path_of(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

/// `harness_ctx_targets` — 설정 파일 relpath → 관리 키 목표값(넣은 차례). 반영하는 하네스의 추적 설정 파일은 쓸 키가 없어도 빈 목록으로
/// 담는다(PC 값 지우기의 대상). opencode 는 모델 행마다 `limit.input` = E.
pub fn targets(entries: &[(CtxHarness, CtxEntry)]) -> Vec<(&'static str, KeyTargets)> {
    let mut targets: Vec<(&'static str, KeyTargets)> = Vec::new();
    for (harness, _) in HARNESS_CTX_FILES {
        let Some((_, entry)) = entries.iter().find(|(name, _)| *name == harness) else { continue };
        let rule = rule(harness);
        let tracked = file_targets(&mut targets, rule.tracked);
        let local = rule.local.map_or(tracked, |local| file_targets(&mut targets, local));
        if rule.model_limits {
            for row in &entry.models {
                let path = path_of(&["provider", &row.provider, "models", &row.id, "limit", "input"]);
                set_target(&mut targets[local].1, path, CtxValue::Int(entry.e));
            }
        }
        match harness {
            CtxHarness::Claude => {
                set_target(&mut targets[local].1, path_of(&["autoCompactWindow"]), CtxValue::Int(claude_window(entry)));
                set_target(&mut targets[tracked].1, path_of(&["idleCompaction"]), CtxValue::Bool(false));
            }
            CtxHarness::Codex => set_target(&mut targets[tracked].1, path_of(&["model_auto_compact_token_limit"]), CtxValue::Int(entry.p)),
            CtxHarness::Opencode => set_target(&mut targets[local].1, path_of(&["compaction", "reserved"]), CtxValue::Int(entry.e - entry.p)),
        }
    }
    targets
}

/// `harness_ctx_removals` — 추적 설정 파일 relpath → 지울 키(같은 하네스의 PC 전용 파일에 쓰는 키).
pub fn removals(targets: &[(&'static str, KeyTargets)]) -> Vec<(&'static str, Vec<Vec<String>>)> {
    RULES
        .iter()
        .filter_map(|rule| {
            let local = rule.local?;
            let (_, keys) = targets.iter().find(|(name, _)| *name == local)?;
            Some((rule.tracked, keys.iter().map(|(path, _)| path.clone()).collect()))
        })
        .collect()
}

/// 하네스의 관리 키 경로가 쓰이는 설정 파일(`_settings_relpath`) — PC 값이면 PC 전용 파일, 아니면 추적 설정 파일.
pub fn settings_relpath(harness: CtxHarness, path: &[String]) -> &'static str {
    let rule = rule(harness);
    let pc_value = match harness {
        CtxHarness::Claude => path != ["idleCompaction"],
        CtxHarness::Codex => false,
        CtxHarness::Opencode => true,
    };
    match (pc_value, rule.local) {
        (true, Some(local)) => local,
        _ => rule.tracked,
    }
}

/// 경로 표기 — 조각을 `.` 으로 잇고 점이 든 조각만 큰따옴표로 감싼다.
pub fn dotted(path: &[String]) -> String {
    path.iter().map(|segment| if segment.contains('.') { format!("\"{segment}\"") } else { segment.clone() }).collect::<Vec<_>>().join(".")
}

/// `_harness_ctx_path` — `dotted` 의 되읽기(정규식 `"([^"]*)"|([^.]+)` 의 findall).
pub fn undotted(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut parts = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '"' {
            if let Some(close) = chars[index + 1..].iter().position(|c| *c == '"') {
                parts.push(chars[index + 1..index + 1 + close].iter().collect());
                index += close + 2;
                continue;
            }
        }
        if chars[index] == '.' {
            index += 1;
            continue;
        }
        let end = chars[index..].iter().position(|c| *c == '.').map_or(chars.len(), |offset| index + offset);
        parts.push(chars[index..end].iter().collect());
        index = end;
    }
    parts
}

/// `_document_key_value_path` — 조각 경로로 문서 안쪽 값을 찾는다(조각을 점에서 가르지 않는다).
pub fn key_value<'d>(document: &'d JValue, path: &[String]) -> Option<&'d JValue> {
    let mut node = document;
    for part in path {
        let JValue::Obj(pairs) = node else { return None };
        node = &pairs.iter().rev().find(|(key, _)| key == part)?.1;
    }
    Some(node)
}

/// `_harness_ctx_same` — 정수 목표는 bool 이 아닌 같은 수(실수는 값으로)만, bool 목표는 같은 bool 만 같다. 없으면 다르다.
pub fn same(found: Option<&JValue>, value: CtxValue) -> bool {
    let Some(actual) = found else { return false };
    matches!(actual, JValue::Bool(_)) == matches!(value, CtxValue::Bool(_)) && py_eq(actual, &value.to_json())
}

fn deep_copy_insert(merged: &mut Vec<(String, JValue)>, key: &str, value: &JValue) {
    match merged.iter_mut().find(|(name, _)| name == key) {
        Some((_, existing @ JValue::Obj(_))) if matches!(value, JValue::Obj(_)) => {
            *existing = merged_pair(existing, value);
        }
        Some((_, existing)) => *existing = value.clone(),
        None => merged.push((key.to_string(), value.clone())),
    }
}

fn merged_pair(left: &JValue, right: &JValue) -> JValue {
    let mut merged = Vec::new();
    for document in [left, right] {
        if let JValue::Obj(pairs) = document {
            for (key, value) in pairs {
                deep_copy_insert(&mut merged, key, value);
            }
        }
    }
    JValue::Obj(merged)
}

/// `_merged_document` — 문서를 깊게 합친 사본(뒤 문서가 이긴다. 객체는 키마다 합치고 그 밖 값은 바꾼다).
pub fn merged(documents: &[&JValue]) -> JValue {
    let mut merged = Vec::new();
    for document in documents {
        if let JValue::Obj(pairs) = document {
            for (key, value) in pairs {
                deep_copy_insert(&mut merged, key, value);
            }
        }
    }
    JValue::Obj(merged)
}

/// `_without_managed_input` — 모델 `limit.input` 을 뺀 사본.
pub fn without_managed_input(document: &JValue) -> JValue {
    let mut copied = document.clone();
    let JValue::Obj(pairs) = &mut copied else { return copied };
    let Some((_, JValue::Obj(providers))) = pairs.iter_mut().find(|(key, _)| key == "provider") else { return copied };
    for (_, provider) in providers.iter_mut() {
        let JValue::Obj(entry) = provider else { continue };
        let Some((_, JValue::Obj(models))) = entry.iter_mut().find(|(key, _)| key == "models") else { continue };
        for (_, model) in models.iter_mut() {
            let JValue::Obj(model_entry) = model else { continue };
            if let Some((_, JValue::Obj(limit))) = model_entry.iter_mut().find(|(key, _)| key == "limit") {
                limit.retain(|(key, _)| key != "input");
            }
        }
    }
    copied
}

fn object_pairs(value: &JValue) -> &[(String, JValue)] {
    match value {
        JValue::Obj(pairs) => pairs,
        _ => &[],
    }
}

/// Python 사전 보기 — 같은 키는 마지막 값이 첫 자리에 있다.
fn dict_items(value: &JValue) -> Vec<(&str, &JValue)> {
    let mut items: Vec<(&str, &JValue)> = Vec::new();
    for (key, item) in object_pairs(value) {
        match items.iter_mut().find(|(name, _)| *name == key) {
            Some(slot) => slot.1 = item,
            None => items.push((key, item)),
        }
    }
    items
}

fn dict_get<'v>(value: &'v JValue, key: &str) -> Option<&'v JValue> {
    object_pairs(value).iter().rev().find(|(name, _)| name == key).map(|(_, item)| item)
}

/// `_harness_ctx_check_objects` — opencode 문서에서 반영이 쓰거나 읽는 객체 자리가 객체인가.
pub fn check_objects(label: &str, document: &JValue) -> Result<(), HarnessCtxError> {
    let need = |value: &JValue, path: String| -> Result<(), HarnessCtxError> {
        if matches!(value, JValue::Obj(_)) {
            Ok(())
        } else {
            Err(HarnessCtxError::one(format!("{label} 의 `{path}` 가 객체가 아닙니다.")))
        }
    };
    if let Some(compaction) = dict_get(document, "compaction") {
        need(compaction, "compaction".to_string())?;
    }
    let Some(providers) = dict_get(document, "provider") else { return Ok(()) };
    need(providers, "provider".to_string())?;
    for (provider, entry) in dict_items(providers) {
        need(entry, format!("provider.{provider}"))?;
        let Some(models) = dict_get(entry, "models") else { continue };
        need(models, format!("provider.{provider}.models"))?;
        for (model, model_entry) in dict_items(models) {
            need(model_entry, format!("provider.{provider}.models.{model}"))?;
            if let Some(limit) = dict_get(model_entry, "limit") {
                need(limit, format!("provider.{provider}.models.{model}.limit"))?;
            }
        }
    }
    Ok(())
}

/// Python 참 값(`or {}` 자리).
fn truthy_object(value: Option<&JValue>) -> Vec<(&str, &JValue)> {
    value.map(dict_items).unwrap_or_default()
}

/// `_opencode_target_models` — 프로젝트 파일(추적, PC 전용 차례)과 전역 설정의 모델 등장 차례, 그다음 실제 선택 모델.
pub fn opencode_targets(project: &[(String, &JValue)], global: &[(String, &JValue)]) -> Result<Vec<(String, String)>, HarnessCtxError> {
    let mut order: Vec<(String, String)> = Vec::new();
    for (label, document) in project.iter().chain(global) {
        check_objects(label, document)?;
        for (provider, entry) in truthy_object(dict_get(document, "provider")) {
            for (model, _) in truthy_object(dict_get(entry, "models")) {
                let pair = (provider.to_string(), model.to_string());
                if !order.contains(&pair) {
                    order.push(pair);
                }
            }
        }
    }
    let mut selected: Option<&JValue> = None;
    for (_, document) in global.iter().chain(project.iter().rev()) {
        if let Some(value) = dict_get(document, "model") {
            selected = Some(value);
        }
    }
    match selected {
        None | Some(JValue::Null) => {}
        Some(JValue::Str(text)) => {
            let (provider, model) = text.split_once('/').unwrap_or((text, ""));
            if !text.contains('/') || provider.is_empty() || model.is_empty() {
                return Err(HarnessCtxError::one("opencode 실제 선택 provider/model 확인 불가"));
            }
            let pair = (provider.to_string(), model.to_string());
            if !order.contains(&pair) {
                order.push(pair);
            }
        }
        Some(_) => return Err(HarnessCtxError::one("opencode 실제 선택 모델 형식 불일치")),
    }
    Ok(order)
}

/// 세 자리 쉼표(`f"{n:,}"`).
pub fn grouped(number: i128) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if number < 0 {
        out.insert(0, '-');
    }
    out
}

/// `_ctx_basis_text` — 모델 가용 한도의 출처 한 줄.
pub fn basis_text(row: &ModelRow) -> String {
    basis_text_from(row, OPENCODE_LISTING_SOURCE)
}

/// `_ctx_basis_text` — opencode 행 괄호 안의 출처를 기록 `basis.source` 글로(현황은 기록을 읽어 그 글을 그대로 싣는다).
pub fn basis_text_from(row: &ModelRow, source: &str) -> String {
    match &row.basis {
        Basis::Claude { model_window, auto_compact_threshold } => format!(
            "Claude Code 조회 · 모델 창 {} − 압축 예약 {}",
            grouped(*model_window),
            grouped(model_window - auto_compact_threshold)
        ),
        Basis::Codex { context_window, max_context_window, model_context_window, percent } => {
            let window = model_context_window.unwrap_or(*context_window);
            let maximum = max_context_window.map(|maximum| format!(" · 최대 {}", grouped(maximum))).unwrap_or_default();
            format!("Codex 모델 목록 · 창 {}{maximum} × {percent}%", grouped(window))
        }
        Basis::Opencode { context, output, input } => {
            let limit = input.map(|input| format!("입력 한도 {} · ", grouped(input))).unwrap_or_default();
            format!(
                "{}/{} · {limit}창 {} − 출력 {} ({source})",
                row.provider,
                row.id,
                grouped(*context),
                grouped(*output)
            )
        }
    }
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn optional(value: Option<i128>) -> JValue {
    value.map_or(JValue::Null, JValue::Int)
}

/// 출처의 기록 꼴(`basis`).
pub fn basis_json(basis: &Basis) -> JValue {
    match basis {
        Basis::Claude { model_window, auto_compact_threshold } => obj(vec![
            ("model_window", JValue::Int(*model_window)),
            ("auto_compact_threshold", JValue::Int(*auto_compact_threshold)),
        ]),
        Basis::Codex { context_window, max_context_window, model_context_window, percent } => obj(vec![
            ("context_window", JValue::Int(*context_window)),
            ("max_context_window", optional(*max_context_window)),
            ("model_context_window", optional(*model_context_window)),
            ("percent", JValue::Int(*percent)),
        ]),
        Basis::Opencode { context, output, input } => {
            let mut pairs = vec![
                ("context", JValue::Int(*context)),
                ("output", JValue::Int(*output)),
                ("source", JValue::Str(OPENCODE_LISTING_SOURCE.to_string())),
            ];
            if let Some(input) = input {
                pairs.push(("input", JValue::Int(*input)));
            }
            obj(pairs)
        }
    }
}

/// 기록 항목의 JSON(키는 기록 문서가 정렬한다).
pub fn entry_json(entry: &CtxEntry) -> JValue {
    let models = entry
        .models
        .iter()
        .map(|row| {
            obj(vec![
                ("id", JValue::Str(row.id.clone())),
                ("provider", JValue::Str(row.provider.clone())),
                ("C", JValue::Int(row.c)),
                ("basis", basis_json(&row.basis)),
            ])
        })
        .collect();
    obj(vec![
        ("models", JValue::Arr(models)),
        ("W", JValue::Int(entry.w)),
        ("C", JValue::Int(entry.c)),
        ("E", JValue::Int(entry.e)),
        ("P", JValue::Int(entry.p)),
        ("checkpoint", JValue::Int(entry.checkpoint)),
        ("precompact", JValue::Int(entry.precompact)),
        ("settings", JValue::Obj(entry.settings.iter().map(|(path, value)| (path.clone(), value.to_json())).collect())),
    ])
}

/// 키를 글자 차례로 정렬한 사본(`sort_keys=True`).
pub fn sorted_keys(value: &JValue) -> JValue {
    match value {
        JValue::Obj(pairs) => {
            let mut pairs: Vec<(String, JValue)> = pairs.iter().map(|(key, item)| (key.clone(), sorted_keys(item))).collect();
            pairs.sort_by(|left, right| left.0.cmp(&right.0));
            JValue::Obj(pairs)
        }
        JValue::Arr(items) => JValue::Arr(items.iter().map(sorted_keys).collect()),
        other => other.clone(),
    }
}

/// 압축 한도 기록 문서(키 정렬) — `inputs` 는 R7-04 `ctx_input_values` 결과.
pub fn record_document(inputs: &[(String, String)], applied_at: &str, entries: &[(CtxHarness, CtxEntry)]) -> JValue {
    let harnesses = entries.iter().map(|(harness, entry)| (harness.as_str().to_string(), entry_json(entry))).collect();
    sorted_keys(&obj(vec![
        ("schema", JValue::Int(CTX_BUDGET_SCHEMA)),
        ("inputs", JValue::Obj(inputs.iter().map(|(key, value)| (key.clone(), JValue::Str(value.clone()))).collect())),
        ("applied_at", JValue::Str(applied_at.to_string())),
        ("harnesses", JValue::Obj(harnesses)),
    ]))
}

/// `_ctx_record_unchanged` 의 비교 — 두 기록이 `applied_at` 밖에서 같은가(Python `==`).
pub fn record_unchanged(previous: &JValue, record: &JValue) -> bool {
    let without = |value: &JValue| match value {
        JValue::Obj(pairs) => {
            let mut pairs = pairs.clone();
            match pairs.iter_mut().find(|(key, _)| key == "applied_at") {
                Some(slot) => slot.1 = JValue::Null,
                None => pairs.push(("applied_at".to_string(), JValue::Null)),
            }
            Some(JValue::Obj(pairs))
        }
        _ => None,
    };
    match (without(previous), without(record)) {
        (Some(left), Some(right)) => py_eq(&left, &right),
        _ => false,
    }
}

/// `_harness_ctx_edit` 의 다시 읽기 확인 — 관리 키가 목표와 같고 지운 키가 없는가.
pub fn verify_edit(relpath: &str, document: &JValue, entries: &[(Vec<String>, CtxValue)], removed: &[Vec<String>]) -> Result<(), HarnessCtxError> {
    for (path, value) in entries {
        if !same(key_value(document, path), *value) {
            return Err(HarnessCtxError::one(format!(
                "{relpath}: 반영 결과를 다시 읽었더니 `{}` 가 {} 가 아닙니다 — 파일을 쓰지 않았습니다.",
                dotted(path),
                value.literal()
            )));
        }
    }
    for path in removed {
        if key_value(document, path).is_some() {
            return Err(HarnessCtxError::one(format!(
                "{relpath}: 반영 결과를 다시 읽었더니 `{}` 가 남아 있습니다 — 파일을 쓰지 않았습니다.",
                dotted(path)
            )));
        }
    }
    Ok(())
}

/// `_harness_ctx_parse` — 설정 글 → 문서. 형식은 확장자가 정한다(`.toml` 은 TOML, 그 밖은 JSONC: 주석 가리기 → 후행 쉼표 지우기 → JSON).
/// 풀지 못하거나 최상위가 객체가 아니면 위반.
pub fn parse_settings(label: &str, text: &str) -> Result<JValue, HarnessCtxError> {
    let parsed = if label.ends_with(".toml") {
        pm_pycompat::pytomllib::loads(text).map_err(|error| error.to_string())
    } else {
        let cleaned = crate::jsonc::strip_jsonc_trailing_commas(&crate::jsonc::mask_jsonc_comments(text));
        pm_pycompat::pyjson::loads(&cleaned).map_err(|error| error.to_string())
    };
    match parsed {
        Err(error) => Err(HarnessCtxError::one(format!("{label} 를 풀지 못했습니다 ({error})."))),
        Ok(document @ JValue::Obj(_)) => Ok(document),
        Ok(_) => Err(HarnessCtxError::one(format!("{label} 의 최상위가 객체가 아닙니다."))),
    }
}

/// `_harness_ctx_edit` — 관리 키를 목표값으로 고치고 `removals` 키를 지운 글과 바뀐 줄. 결과를 다시 풀어 확인한다(아니면 위반, 파일은
/// 쓰지 않는다). 줄은 `{relpath} {경로} {옛 값 또는 (없음)} → {새 값}`, 지움은 `… {옛 값} → (지움)`.
pub fn edit_settings(relpath: &str, text: &str, entries: &[(Vec<String>, CtxValue)], removals: &[Vec<String>]) -> Result<(String, Vec<String>), HarnessCtxError> {
    let refused = |error: crate::jsonc_edit::JsoncEditError| HarnessCtxError::one(format!("{relpath}: {error}"));
    let mut text = text.to_string();
    let mut lines = Vec::new();
    for path in removals {
        let (next, old) = crate::jsonc_edit::remove_member(&text, path).map_err(refused)?;
        text = next;
        if let Some(old) = old {
            lines.push(format!("{relpath} {} {old} → (지움)", dotted(path)));
        }
    }
    for (path, value) in entries {
        let (next, old) = if relpath.ends_with(".toml") {
            let CtxValue::Int(number) = value else { unreachable!("TOML 관리 키는 정수다") };
            crate::toml_line_edit::set_top_level_integer(&text, &path[0], *number)
        } else {
            crate::jsonc_edit::set_value(&text, path, value).map_err(refused)?
        };
        text = next;
        let literal = value.literal();
        if old.as_deref() != Some(literal.as_str()) {
            lines.push(format!("{relpath} {} {} → {literal}", dotted(path), old.as_deref().unwrap_or("(없음)")));
        }
    }
    let document = parse_settings(relpath, &text)?;
    verify_edit(relpath, &document, entries, removals)?;
    Ok((text, lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn violations(result: Result<(), HarnessCtxError>) -> Vec<String> {
        result.unwrap_err().violations
    }

    fn codex_row(c: i128) -> ModelRow {
        ModelRow {
            id: "gpt-fixture".into(),
            provider: "openai".into(),
            c,
            basis: Basis::Codex { context_window: 272_000, max_context_window: Some(872_000), model_context_window: Some(600_000), percent: 95 },
        }
    }

    fn claude_row() -> ModelRow {
        ModelRow { id: "m".into(), provider: "firstParty".into(), c: 967_000, basis: Basis::Claude { model_window: 1_000_000, auto_compact_threshold: 967_000 } }
    }

    fn opencode_row(provider: &str, id: &str, c: i128) -> ModelRow {
        ModelRow { id: id.into(), provider: provider.into(), c, basis: Basis::Opencode { context: 128_000, output: 16_000, input: Some(100_000) } }
    }

    /// `test_validate_collects_order_and_range_violations`(옮김) — 위반을 모두 모으고, 빈 값에 `(기본값)`, 비ASCII 숫자는 정수가 아니다.
    #[test]
    fn validate_collects_order_and_range_violations() {
        let found = violations(validate(&values(&[("ctx.checkpoint_at_pct", "x"), ("ctx.compact_at_pct", "100")]), &[]));
        assert_eq!(found, ["`ctx.checkpoint_at_pct=x` 는 정수가 아닙니다.", "`ctx.compact_at_pct=100` 는 0 보다 크고 100 보다 작아야 합니다."]);
        let found = violations(validate(&values(&[("ctx.checkpoint_at_pct", "90")]), &[]));
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("`ctx.checkpoint_at_pct=90` 는 `ctx.precompact_at_pct="), "{found:?}");
        assert!(found[0].contains("(기본값) 보다 작아야 합니다 (중간 기록 권고 < 압축 임박 경고 < 압축)."), "{found:?}");
        assert_eq!(violations(validate(&values(&[("ctx.checkpoint_at_pct", "٣")]), &[])), ["`ctx.checkpoint_at_pct=٣` 는 정수가 아닙니다."]);
        // 부호와 앞 0 은 정수 값으로 적는다.
        let found = violations(validate(&values(&[("ctx.checkpoint_at_pct", "+070"), ("ctx.precompact_at_pct", "060")]), &[]));
        assert_eq!(found, ["`ctx.checkpoint_at_pct=70` 는 `ctx.precompact_at_pct=60` 보다 작아야 합니다 (중간 기록 권고 < 압축 임박 경고 < 압축)."]);
        assert!(validate(&values(&[]), &CtxHarness::ALL).is_ok());
    }

    /// `test_validate_harness_specific_limits`(옮김) — 설정 파일이 있는 하네스의 사용 한도만 본다. i128 을 넘는 값도 위반이다(D10).
    #[test]
    fn validate_harness_specific_limits() {
        let given = values(&[("harness.claude.ctx_window_tokens", "0"), ("harness.codex.ctx_window_tokens", "-3")]);
        assert_eq!(violations(validate(&given, &[CtxHarness::Claude])), ["`harness.claude.ctx_window_tokens=0` 는 양의 정수여야 합니다."]);
        assert_eq!(violations(validate(&given, &[CtxHarness::Claude, CtxHarness::Codex])).len(), 2);
        let huge = "1".repeat(40);
        let found = violations(validate(&values(&[("harness.claude.ctx_window_tokens", &huge)]), &[CtxHarness::Claude]));
        assert_eq!(found, [format!("`harness.claude.ctx_window_tokens={huge}` 는 양의 정수여야 합니다.")]);
        assert!(is_input_key("ctx.compact_at_pct") && is_input_key("harness.opencode.ctx_window_tokens"));
        assert!(!is_input_key("harness.gemini.ctx_window_tokens") && !is_input_key("ctx.nudge_pct"));
    }

    /// `test_targets_floor_and_reserved`(옮김) — P 는 내림, opencode 행마다 `limit.input` = E, reserved = E − P, Claude 창 = P + d,
    /// 하네스 C 는 행 C 의 최솟값.
    #[test]
    fn targets_floor_and_reserved() {
        let given = values(&[("harness.opencode.ctx_window_tokens", "150001"), ("ctx.compact_at_pct", "85")]);
        let entry = entry(CtxHarness::Opencode, &given, vec![opencode_row("p", "a.b", 120_000), opencode_row("p", "c", 100_000)]).unwrap();
        assert_eq!((entry.c, entry.e, entry.p), (100_000, 100_000, 85_000));
        let claude = super::entry(CtxHarness::Claude, &values(&[("harness.claude.ctx_window_tokens", "200001")]), vec![claude_row()]).unwrap();
        assert_eq!(claude.p, 200_001 * 90 / 100);
        assert_eq!(claude_window(&claude), claude.p + 33_000);
        let found = targets(&[(CtxHarness::Claude, claude.clone()), (CtxHarness::Opencode, entry.clone())]);
        let names: Vec<&str> = found.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, [".claude/settings.json", ".claude/settings.local.json", ".opencode/opencode.jsonc", ".opencode/opencode.json"]);
        assert!(found[2].1.is_empty());
        let local = &found[3].1;
        assert_eq!(dotted(&local[0].0), "provider.p.models.\"a.b\".limit.input");
        assert_eq!(local[2], (vec!["compaction".to_string(), "reserved".to_string()], CtxValue::Int(15_000)));
        let removed = removals(&found);
        assert_eq!(removed[0], (".claude/settings.json", vec![vec!["autoCompactWindow".to_string()]]));
        assert_eq!(removed[1].1.len(), 3);
        // C ≤ 0 은 형식 위반이다.
        let error = super::entry(CtxHarness::Codex, &[], vec![codex_row(0)]).unwrap_err();
        assert_eq!(error.violations, ["Codex 모델 한도 조회 결과의 형식이 맞지 않습니다."]);
        // Codex 90%·Claude 범위.
        let mut codex = super::entry(CtxHarness::Codex, &[], vec![codex_row(570_000)]).unwrap();
        assert!(check_codex(&codex).is_ok());
        codex.p = 540_001;
        assert_eq!(check_codex(&codex).unwrap_err().violations, ["Codex 압축 지점 540001 은 실효 창의 90%(540000) 이하여야 합니다 — 압축 비율을 낮추십시오."]);
        let small = super::entry(CtxHarness::Claude, &values(&[("harness.claude.ctx_window_tokens", "50000")]), vec![claude_row()]).unwrap();
        assert!(check_claude_range(&small).unwrap_err().violations[0].starts_with("Claude Code autoCompactWindow 78000(압축 지점 45000 + 압축 예약 33000)은 100000~1000000"));
        assert!(check_claude_confirm(&claude, 213_000, claude.p).is_ok());
        assert!(check_claude_confirm(&claude, 213_000, 1).is_err());
    }

    /// `test_t0949_bool_is_not_integer_one`(옮김) — 정수 목표는 bool 과 다르고 실수와는 값으로 같다. 없으면 다르다.
    #[test]
    fn t0949_bool_is_not_integer_one() {
        assert!(!same(Some(&JValue::Bool(true)), CtxValue::Int(1)));
        assert!(same(Some(&JValue::Float(597_000.0)), CtxValue::Int(597_000)));
        assert!(same(Some(&JValue::Int(1)), CtxValue::Int(1)));
        assert!(!same(None, CtxValue::Int(1)));
        assert!(!same(Some(&JValue::Float(f64::NAN)), CtxValue::Int(1)));
    }

    /// `test_t0952_bool_target_equals_only_bool`(옮김).
    #[test]
    fn t0952_bool_target_equals_only_bool() {
        assert!(!same(Some(&JValue::Int(0)), CtxValue::Bool(false)));
        assert!(same(Some(&JValue::Bool(false)), CtxValue::Bool(false)));
        assert!(!same(Some(&JValue::Bool(true)), CtxValue::Bool(false)));
    }

    /// `t0949_apply_reread_refuses_unwritten_value`(바꿔 옮김: `verify_edit` 직접) — 목표와 다른 값, 남은 지울 키는 거부 글.
    #[test]
    fn t0949_apply_reread_refuses_unwritten_value() {
        let document = pm_pycompat::pyjson::loads(r#"{"a": true, "b": {"c": 1}}"#).unwrap();
        let path = |text: &str| undotted(text);
        let error = verify_edit(".claude/settings.json", &document, &[(path("a"), CtxValue::Int(1))], &[]).unwrap_err();
        assert_eq!(error.violations, [".claude/settings.json: 반영 결과를 다시 읽었더니 `a` 가 1 가 아닙니다 — 파일을 쓰지 않았습니다."]);
        let error = verify_edit("x", &document, &[], &[path("b.c")]).unwrap_err();
        assert_eq!(error.violations, ["x: 반영 결과를 다시 읽었더니 `b.c` 가 남아 있습니다 — 파일을 쓰지 않았습니다."]);
        assert!(verify_edit("x", &document, &[(path("a"), CtxValue::Bool(true))], &[path("b.d")]).is_ok());
    }

    /// `test_pm_update.py::conf_apply_key_groups_select_steps`(바꿔 옮김: 사용 한도 키 판정 부분) — 경로 표기의 되읽기, 기록 문서 정렬,
    /// 출처 한 줄의 세 자리 쉼표.
    #[test]
    fn path_notation_record_and_basis_text() {
        for text in ["autoCompactWindow", "provider.ollama.models.\"glm-5.3:cloud\".limit.input"] {
            assert_eq!(dotted(&undotted(text)), text);
        }
        assert_eq!(undotted("provider.\"a.b\".models.q\"x.limit.input"), ["provider", "a.b", "models", "q\"x", "limit", "input"]);
        assert_eq!(basis_text(&claude_row()), "Claude Code 조회 · 모델 창 1,000,000 − 압축 예약 33,000");
        assert_eq!(basis_text(&codex_row(1)), "Codex 모델 목록 · 창 600,000 · 최대 872,000 × 95%");
        assert_eq!(basis_text(&opencode_row("mine", "m1", 1)), "mine/m1 · 입력 한도 100,000 · 창 128,000 − 출력 16,000 (opencode 모델 목록)");
        let entry = super::entry(CtxHarness::Codex, &[], vec![codex_row(570_000)]).unwrap();
        let record = record_document(&[("b".into(), "1".into())], "2026-01-01T00:00:00+00:00", &[(CtxHarness::Codex, entry)]);
        let text = pm_pycompat::pyjson::dumps(&record, pm_pycompat::pyjson::JsonLayout::OneLine);
        assert!(text.starts_with(r#"{"applied_at": "2026-01-01T00:00:00+00:00", "harnesses": {"codex": {"C": 570000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": "#), "{text}");
        let mut other = record.clone();
        if let JValue::Obj(pairs) = &mut other {
            pairs[0].1 = JValue::Str("later".into());
        }
        assert!(record_unchanged(&record, &other));
        assert!(!record_unchanged(&JValue::Arr(Vec::new()), &other));
        assert_eq!(grouped(-1_234_567), "-1,234,567");
    }

    /// 문서 합치기(뒤가 이김, 객체는 키마다)와 `limit.input` 뺀 사본, opencode 대상 모델 차례와 선택 모델, 객체 자리.
    #[test]
    fn merged_targets_and_object_slots() {
        let parse = |text: &str| pm_pycompat::pyjson::loads(text).unwrap();
        let tracked = parse(r#"{"provider": {"p": {"models": {"a": {"limit": {"input": 5, "context": 9}}}}}, "model": "p/a"}"#);
        let local = parse(r#"{"provider": {"p": {"models": {"b": {}}}}, "compaction": {"reserved": 1}}"#);
        let merged = merged(&[&local, &tracked]);
        let text = pm_pycompat::pyjson::dumps(&without_managed_input(&merged), pm_pycompat::pyjson::JsonLayout::OneLine);
        assert_eq!(text, r#"{"provider": {"p": {"models": {"b": {}, "a": {"limit": {"context": 9}}}}}, "compaction": {"reserved": 1}, "model": "p/a"}"#);
        let global = parse(r#"{"provider": {"g": {"models": {"x": {}}}}, "model": "g/sel"}"#);
        let order = opencode_targets(&[("t".into(), &tracked), ("l".into(), &local)], &[("G".into(), &global)]).unwrap();
        let pairs: Vec<String> = order.iter().map(|(p, m)| format!("{p}/{m}")).collect();
        assert_eq!(pairs, ["p/a", "p/b", "g/x"]);
        let selected = opencode_targets(&[("t".into(), &parse(r#"{}"#))], &[("G".into(), &global)]).unwrap();
        assert_eq!(selected.last().unwrap(), &("g".to_string(), "sel".to_string()));
        assert_eq!(opencode_targets(&[("t".into(), &parse(r#"{"model": 3}"#))], &[]).unwrap_err().violations, ["opencode 실제 선택 모델 형식 불일치"]);
        assert_eq!(opencode_targets(&[("t".into(), &parse(r#"{"model": "x/"}"#))], &[]).unwrap_err().violations, ["opencode 실제 선택 provider/model 확인 불가"]);
        assert!(opencode_targets(&[("t".into(), &parse(r#"{"model": null}"#))], &[]).unwrap().is_empty());
        let bad = parse(r#"{"provider": {"p": {"models": {"m": {"limit": 3}}}}}"#);
        assert_eq!(check_objects("L", &bad).unwrap_err().violations, ["L 의 `provider.p.models.m.limit` 가 객체가 아닙니다."]);
        assert_eq!(check_objects("L", &parse(r#"{"compaction": []}"#)).unwrap_err().violations, ["L 의 `compaction` 가 객체가 아닙니다."]);
        assert_eq!(settings_relpath(CtxHarness::Claude, &undotted("idleCompaction")), ".claude/settings.json");
        assert_eq!(settings_relpath(CtxHarness::Claude, &undotted("autoCompactWindow")), ".claude/settings.local.json");
        assert_eq!(settings_relpath(CtxHarness::Codex, &undotted("model_auto_compact_token_limit")), ".codex/config.toml");
    }

    /// 추적 설정 파일 표는 어댑터 설정 채널의 그 하네스 줄에 있다(Python 은 채널 표에서 이끌어 낸다).
    #[test]
    fn tracked_files_are_adapter_channel_entries() {
        for (harness, relpath) in HARNESS_CTX_FILES {
            assert!(crate::adapter_specs::harness_channel(harness.as_str()).iter().any(|(path, _)| *path == relpath), "{relpath}");
            assert_eq!(rule(harness).tracked, relpath);
        }
    }

    /// 두 경고 비율만 낸다. 틀린 비율은 기본값으로 바꾸지 않고 오류다.
    #[test]
    fn thresholds_come_from_checked_ratios() {
        let of = |pairs: &[(&str, &str)]| thresholds(&values(pairs)).map(|found| (found.checkpoint_at_pct, found.precompact_at_pct));
        let defaults = thresholds(&[]).unwrap();
        assert!(0 < defaults.checkpoint_at_pct && defaults.checkpoint_at_pct < defaults.precompact_at_pct);
        assert_eq!(of(&[("ctx.checkpoint_at_pct", "50"), ("ctx.precompact_at_pct", "60")]).unwrap(), (50, 60));
        for bad in [&[("ctx.checkpoint_at_pct", "x")][..], &[("ctx.checkpoint_at_pct", "90"), ("ctx.precompact_at_pct", "60")], &[("ctx.precompact_at_pct", "0")]] {
            assert!(of(bad).is_err(), "{bad:?}");
        }
    }
}
