//! 리뷰 블록 판독·행 해석·기대값 대조·요약과 빈 양식 렌더 (Python `domain/review_form.py` 의 읽기 쪽과
//! `domain/review_state.py` 중 `board show` 가 쓰는 부분).

use pm_pycompat::pyfmt::{py_lstrip, py_repr_str, py_repr_str_list, py_splitlines, py_strip};
use pm_pycompat::pyjson::{dumps_str, loads_rejecting_duplicates, JValue, JsonErrorKind};
use crate::round_rules::Round;
use regex::Regex;
use std::sync::OnceLock;

pub const INTERNAL_REVIEW_ROLE: &str = "code-reviewer";
pub const ADDITIONAL_REVIEWER_ROLE: &str = "additional-reviewer";
pub const REVIEW_ROLES: [&str; 2] = [INTERNAL_REVIEW_ROLE, ADDITIONAL_REVIEWER_ROLE];
pub const PM_REVIEW_BLOCK: &str = "pm-review-v1";
pub const PM_REVIEW_DISPOSITION_BLOCK: &str = "pm-review-disposition-v1";
pub const PM_REVIEW_VERIFY_BLOCK: &str = "pm-review-verify-v1";
pub const PM_REVIEW_CONFIRMATION_BLOCK: &str = "pm-review-confirmation-v1";
pub const ARCHITECT_TEST_BLOCK: &str = "pm-architect-tests-v1";
pub const PM_REVIEW_VERSION: i128 = 3;
pub const PM_REVIEW_SUPPORTED_VERSIONS: [i128; 3] = [1, 2, 3];
pub const PM_REVIEW_SEVERITY_MIN_VERSION: i128 = 2;
pub const PM_REVIEW_SEVERITY_UNSPECIFIED_LABEL: &str = "미기재";
pub const PM_REVIEW_DISPOSITION_VERSION: i128 = 1;
pub const PM_REVIEW_CLASSES: [&str; 3] = ["implementation-defect", "spec-violation", "design-proposal"];
pub const PM_REVIEW_DECISIONS: [&str; 3] = ["accepted", "rejected", "decision-required"];
pub const PM_REVIEW_CONFIRMATION_STATES: [&str; 3] = ["resolved", "unresolved", "regressed"];
/// 해소 상태 — 나머지 상태(미해소·퇴행)는 남은 must-fix 다.
pub const PM_REVIEW_CONFIRMATION_RESOLVED: &str = PM_REVIEW_CONFIRMATION_STATES[0];
pub const PM_REVIEW_SEVERITIES: [&str; 3] = ["must-fix", "should-fix", "suggestion"];
/// 반드시 고쳐야 하는 단계.
pub const PM_REVIEW_SEVERITY_MUST_FIX: &str = PM_REVIEW_SEVERITIES[0];
pub const PM_REVIEW_PAYLOAD_KEYS: [&str; 3] = ["version", "findings", "confirmations"];
pub const PM_REVIEW_FINDING_KEYS: [&str; 8] =
    ["id", "class", "severity", "authority", "evidence", "recommendation", "fix_contract", "design_change"];
pub const PM_REVIEW_LEGACY_FINDING_KEYS: [&str; 7] =
    ["id", "class", "severity", "authority", "evidence", "recommendation", "design_change"];
pub const PM_REVIEW_FIX_CONTRACT_KEYS: [&str; 6] = ["location", "failure", "design", "test", "command", "expected"];
pub const PM_REVIEW_CONFIRMATION_KEYS: [&str; 3] = ["id", "status", "evidence"];
pub const PM_REVIEW_DISPOSITION_PAYLOAD_KEYS: [&str; 4] =
    ["version", "reviewer_role", "reviewer_ordinal", "dispositions"];
pub const PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS: [&str; 4] =
    ["version", "reviewer_role", "reviewer_ordinal", "finding_zero"];
pub const PM_REVIEW_DISPOSITION_ROLE_KEY: &str = "reviewer_role";
pub const PM_REVIEW_DISPOSITION_KEYS: [&str; 5] = ["id", "decision", "reason", "scope", "prerequisite"];
pub const PM_REVIEW_VERIFY_VERSION: i128 = 1;
pub const PM_REVIEW_VERIFY_PAYLOAD_KEYS: [&str; 2] = ["version", "verifications"];
pub const PM_REVIEW_VERIFY_ROW_KEYS: [&str; 6] = ["id", "machine_verifiable", "command", "expected", "before", "reason"];
/// 수정 방법 빈틈 보고 사유(dev 의 기계 선언).
pub const PM_REVIEW_VERIFY_GAP_REASON: &str = "prescription-gap";
/// PM 이 같은 fix 단계에서 직접 닫는 finding 의 표시.
pub const PM_REVIEW_VERIFY_PM_OWNED_REASON: &str = "pm-owned";
/// `machine_verifiable=false` 일 때만 쓰는 닫힌 사유.
pub const PM_REVIEW_VERIFY_REASONS: [&str; 5] = [
    "design-judgment",
    "adversarial-probing",
    "not-reproducible",
    PM_REVIEW_VERIFY_GAP_REASON,
    PM_REVIEW_VERIFY_PM_OWNED_REASON,
];
pub const PM_REVIEW_MACHINE_CONFIRMATION_VERSION: i128 = 1;
pub const PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS: [&str; 3] = ["version", "round", "confirmations"];
pub const PM_REVIEW_MACHINE_CONFIRMATION_ROW_KEYS: [&str; 4] = ["id", "status", "command", "observed"];
pub const PM_REVIEW_VERIFY_FORM_VALUE_KEYS: [&str; 4] = ["command", "expected", "before", "reason"];
const MACHINE_VERIFIABLE_PLACEHOLDER: &str = "<true|false>";
const COMMAND_FORBIDDEN_TOKENS: [(&str, &str); 9] = [
    ("\n", "개행"),
    ("\r", "개행"),
    (";", "`;`"),
    ("&", "`&`"),
    ("|", "`|`"),
    (">", "`>`"),
    ("<", "`<`"),
    ("`", "백틱"),
    ("$(", "`$(`"),
];
const CONTRACT_PLACEHOLDER_WORDS: [&str; 8] = ["todo", "tbd", "placeholder", "n/a", "na", "none", "미정", "미기재"];

pub const CONFIRM_ROUND_SCOPE_RULE: &str = "이 라운드는 직전 must-fix의 해소 확인 전용이다 — 신규 탐색은 그 fix diff로 제한하고, 신규 발견은 `NEW`로만 분리해 보고한다. 기존 finding 은 `confirmations` 로만 참조하고 `findings` 에는 신규 ID 만 쓴다 — 같은 ID 를 양쪽에 실으면 돌려받기가 그 라운드를 거부한다.";
const NEXT_FINDING_ID_RULE_HEAD: &str = "이번 라운드의 새 finding 은 `";
const NEXT_FINDING_ID_RULE_TAIL: &str = "` 부터 연번으로 매긴다 — finding ID 는 티켓 전역 유일이라 명세·앞 라운드에 이미 있는 번호를 다시 선언하면 이 라운드를 돌려받지 못한다.";
const PM_REVIEW_VERIFY_VALUE_RULES: &str = "reason 은 machine_verifiable=false 일 때만 채운다. expected 는 그 커맨드 output 에 그대로 나오는 짧은 부분 문자열만 적는다(수치·핵심 토큰 — 산문 설명은 이 자리가 아니라 라운드 본문에 쓴다). 확인은 rc 0 이고 expected 가 출력에 포함돼야 통과다 — 부재 단언은 `grep -L`/`-c 0` 이 rc 1 이라 통과할 수 없으니 실제 남은 건수를 기대값으로 쓴다.";
const PM_REVIEW_FIX_TEST_RULE: &str = "fix_contract.test는 새 시험 추가·수정이면 그 시험 파일 경로로 시작한다(구분자 / 가 든 경로, 최상위 파일은 ./이름). 기존 시험 재실행은 existing: 다음 공백 뒤에 그 경로를 적는다. 경로 뒤 설명에 적은 다른 파일은 연결하지 않는다. 트리 안 경로는 새 시험이면 그 파일의 변경을, 기존 시험이면 실재 파일과 location 수정 경로 변경을 요구한다. 절대 경로와 트리 밖 경로는 파일을 보지 않는다. command는 실제 실행한다. 시험 경로가 없는 지적은 location 수정 경로 변경을 요구한다.";

fn concrete_fix_contract_rule() -> String {
    format!(
        "모든 finding의 fix_contract 여섯 문자열은 구체값으로 채운다 — angle-bracket metavariable와 parser 금지어({})를 쓰지 않는다. {}",
        CONTRACT_PLACEHOLDER_WORDS.join("·"),
        PM_REVIEW_FIX_TEST_RULE
    )
}

/// `PMReviewError.code` — 거부 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewErrorCode {
    Unsealed,
    Malformed,
    Pending,
    DecisionRequired,
    RepeatedUnresolved,
}

impl ReviewErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReviewErrorCode::Unsealed => "unsealed",
            ReviewErrorCode::Malformed => "malformed",
            ReviewErrorCode::Pending => "pending",
            ReviewErrorCode::DecisionRequired => "decision-required",
            ReviewErrorCode::RepeatedUnresolved => "repeated-unresolved",
        }
    }
}

/// `PMReviewError` — 표시 글은 `str(exc)`(`message`). `channels` 는 "pending" 에서만 채워지는
/// (리뷰 역할, 순번) 목록이다. `json_too_deep` 은 블록 JSON 이 겹침 깊이 상한을 넘어 실패했을 때만 참이다
/// (Rust 판만 읽지 못하는 입력. 손상 글은 그대로 두고, 형식 실패를 접는 자리가 이 경우를 오류로 올린다).
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewError {
    pub code: ReviewErrorCode,
    pub message: String,
    pub channels: Vec<(String, u64)>,
    pub json_too_deep: bool,
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub(crate) fn malformed(message: impl Into<String>) -> ReviewError {
    ReviewError { code: ReviewErrorCode::Malformed, message: message.into(), channels: Vec::new(), json_too_deep: false }
}

/// 파이썬 `repr()` — JSON 으로 읽은 값.
pub fn jrepr(v: &JValue) -> String {
    match v {
        JValue::Null => "None".into(),
        JValue::Bool(b) => (if *b { "True" } else { "False" }).into(),
        JValue::Int(i) => i.to_string(),
        JValue::BigInt(s) => s.clone(),
        JValue::Float(f) if f.is_nan() => "nan".into(),
        JValue::Float(f) if f.is_infinite() => (if *f > 0.0 { "inf" } else { "-inf" }).into(),
        JValue::Float(f) => pm_pycompat::pyyaml::py_float_repr(*f),
        JValue::Str(s) => py_repr_str(s),
        JValue::Arr(a) => format!("[{}]", a.iter().map(jrepr).collect::<Vec<_>>().join(", ")),
        JValue::Obj(m) => format!(
            "{{{}}}",
            m.iter().map(|(k, x)| format!("{}: {}", py_repr_str(k), jrepr(x))).collect::<Vec<_>>().join(", ")
        ),
    }
}

// ── 블록 판독 ────────────────────────────────────────────────────────────

pub struct Block {
    pub kind: String,
    pub value: Vec<(String, JValue)>,
}

impl Block {
    fn get(&self, key: &str) -> Option<&JValue> {
        self.value.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    fn has(&self, key: &str) -> bool {
        self.value.iter().any(|(k, _)| k == key)
    }
}

fn fence_candidate_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^`{3,}(pm-review[^\s`]*)").unwrap())
}

/// `_pm_review_json_blocks` — 정확한 versioned fence 만 읽고 손상·미종결·중첩은 거부.
pub fn json_blocks(text: &str) -> Result<Vec<Block>, ReviewError> {
    let lines = py_splitlines(text, true);
    let supported = [PM_REVIEW_BLOCK, PM_REVIEW_DISPOSITION_BLOCK, PM_REVIEW_VERIFY_BLOCK, PM_REVIEW_CONFIRMATION_BLOCK];
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index].trim_end_matches(['\r', '\n']);
        let stripped = py_lstrip(line);
        let Some(caps) = fence_candidate_re().captures(stripped) else {
            index += 1;
            continue;
        };
        let candidate = caps[1].to_string();
        if line != format!("```{candidate}") || !supported.contains(&candidate.as_str()) {
            return Err(malformed(format!("지원하지 않거나 손상된 review fence: {}", py_repr_str(line))));
        }
        let mut closing = index + 1;
        while closing < lines.len() && lines[closing].trim_end_matches(['\r', '\n']) != "```" {
            if lines[closing].starts_with("```") {
                return Err(malformed(format!("{candidate} block 안 fence 중첩")));
            }
            closing += 1;
        }
        if closing >= lines.len() {
            return Err(malformed(format!("{candidate} block 종료 fence 누락")));
        }
        let payload: String = lines[index + 1..closing].concat();
        let value = loads_rejecting_duplicates(&payload).map_err(|e| ReviewError {
            json_too_deep: e.kind == JsonErrorKind::TooDeep,
            ..malformed(format!("{candidate} JSON 파싱 실패: {e}"))
        })?;
        let JValue::Obj(value) = value else {
            return Err(malformed(format!("{candidate} payload는 JSON object여야 합니다")));
        };
        blocks.push(Block { kind: candidate, value });
        index = closing + 1;
    }
    Ok(blocks)
}

/// `_pm_review_exact_keys` — 키 집합이 정확히 같아야 한다.
pub fn exact_keys(value: &[(String, JValue)], expected: &[&str], label: &str) -> Result<(), ReviewError> {
    let have: Vec<&str> = value.iter().map(|(k, _)| k.as_str()).collect();
    let mut missing: Vec<&str> = expected.iter().copied().filter(|k| !have.contains(k)).collect();
    let mut extra: Vec<&str> = have.iter().copied().filter(|k| !expected.contains(k)).collect();
    if missing.is_empty() && extra.is_empty() {
        return Ok(());
    }
    missing.sort();
    extra.sort();
    extra.dedup();
    Err(malformed(format!(
        "{label} schema 불일치(missing={}, extra={})",
        py_repr_str_list(&missing),
        py_repr_str_list(&extra)
    )))
}

fn get<'a>(value: &'a [(String, JValue)], key: &str) -> Option<&'a JValue> {
    value.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// `_pm_review_version` — bool 이 아닌 정수이고 허용 목록 안이어야 한다.
pub fn version(value: &[(String, JValue)], label: &str, allowed: &[i128]) -> Result<i128, ReviewError> {
    match get(value, "version").and_then(JValue::as_int) {
        Some(v) if allowed.contains(&v) => Ok(v),
        _ => {
            let expected: Vec<String> = allowed.iter().map(|v| v.to_string()).collect();
            Err(malformed(format!("{label} version은 정수 {}이어야 합니다", expected.join(" 또는 "))))
        }
    }
}

fn finding_id_prefix(role: &str) -> Result<&'static str, ReviewError> {
    match role {
        INTERNAL_REVIEW_ROLE => Ok("F"),
        ADDITIONAL_REVIEWER_ROLE => Ok("X"),
        _ => Err(malformed(format!("review 채널이 아닌 역할: {role}"))),
    }
}

fn nonempty_string(value: Option<&JValue>, field: &str) -> Result<String, ReviewError> {
    match value {
        Some(JValue::Str(s)) if !py_strip(s).is_empty() => Ok(py_strip(s).to_string()),
        _ => Err(malformed(format!("{field}는 비어 있지 않은 문자열이어야 합니다"))),
    }
}

fn contract_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let words: Vec<String> = CONTRACT_PLACEHOLDER_WORDS.iter().map(|w| regex::escape(w)).collect();
        Regex::new(&format!(r"(?i)<[^>\n]+>|^(?:{})(?:\b|$)", words.join("|"))).unwrap()
    })
}

fn contract_string(value: Option<&JValue>, field: &str) -> Result<String, ReviewError> {
    let text = nonempty_string(value, field)?;
    if contract_placeholder_re().is_match(&text) {
        return Err(malformed(format!("{field}를 placeholder가 아닌 실값으로 채워야 합니다")));
    }
    Ok(text)
}

fn command_shape_hint() -> String {
    let mut labels: Vec<&str> = Vec::new();
    for (_, label) in COMMAND_FORBIDDEN_TOKENS {
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    format!("금지 토큰({}) 없는 단일 명령", labels.join(" "))
}

/// `_pm_review_command_forbidden_token` — 커맨드에 든 첫 금지 토큰.
fn command_forbidden_token(command: &str) -> Option<&'static str> {
    COMMAND_FORBIDDEN_TOKENS.iter().find(|(token, _)| command.contains(token)).map(|(token, _)| *token)
}

/// `_pm_review_assert_verify_command_shape` — 재현 커맨드는 금지 토큰 없는 단일 명령이어야 한다.
pub fn assert_verify_command_shape(command: &str, field: &str) -> Result<(), ReviewError> {
    if command_forbidden_token(command).is_some() {
        return Err(malformed(format!("{field} 는 {}이어야 합니다: {}", command_shape_hint(), py_repr_str(command))));
    }
    Ok(())
}

fn assert_id_namespace(finding_id: &str, role: &str, field: &str) -> Result<(), ReviewError> {
    let prefix = finding_id_prefix(role)?;
    if !finding_id.starts_with(&format!("{prefix}-")) {
        return Err(malformed(format!(
            "{field} 채널 접두 불일치: {} — {role} 는 {prefix}-NNN 형식이어야 합니다",
            py_repr_str(finding_id)
        )));
    }
    Ok(())
}

/// `_pm_review_assert_any_channel_id` — 두 리뷰 채널 접두 가운데 하나면 통과.
pub fn assert_any_channel_id(finding_id: &str, field: &str) -> Result<(), ReviewError> {
    if REVIEW_ROLES.iter().any(|role| assert_id_namespace(finding_id, role, field).is_ok()) {
        return Ok(());
    }
    let prefixes: Vec<&str> = REVIEW_ROLES.iter().map(|role| finding_id_prefix(role)).collect::<Result<_, _>>()?;
    Err(malformed(format!(
        "{field} 채널 접두 불일치: {} — {}-NNN 형식이어야 합니다",
        py_repr_str(finding_id),
        prefixes.join("/")
    )))
}

fn review_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[A-Z][A-Z0-9]*(?:-[A-Z0-9]+)+\z").unwrap())
}

/// `PMReviewFinding` — `fix_contract` 는 판 3 에서만 있고 칸 순서는 `PM_REVIEW_FIX_CONTRACT_KEYS` 다.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub id: String,
    pub classification: String,
    pub authority: String,
    pub evidence: String,
    pub recommendation: String,
    pub design_change: bool,
    pub reviewer_ordinal: u64,
    pub severity: String,
    pub reviewer_role: String,
    pub fix_contract: Option<Vec<(String, String)>>,
}

/// `_pm_review_finding_keys` — 판별 finding 키 집합(판 1 은 severity 이전 스키마).
fn finding_keys(version: i128) -> Vec<&'static str> {
    if version >= 3 {
        PM_REVIEW_FINDING_KEYS.to_vec()
    } else if version >= PM_REVIEW_SEVERITY_MIN_VERSION {
        PM_REVIEW_LEGACY_FINDING_KEYS.to_vec()
    } else {
        PM_REVIEW_LEGACY_FINDING_KEYS.iter().copied().filter(|k| *k != "severity").collect()
    }
}

/// `set(value) == set(keys)`.
fn key_set_equals(value: &[(String, JValue)], keys: &[&str]) -> bool {
    let mut have: Vec<&str> = value.iter().map(|(k, _)| k.as_str()).collect();
    have.sort();
    have.dedup();
    let mut want: Vec<&str> = keys.to_vec();
    want.sort();
    want.dedup();
    have == want
}

/// `_pm_review_parse_finding` — 검사 순서는 Python 과 같다(첫 오류 글이 같아야 한다).
pub fn parse_finding(value: &JValue, reviewer_ordinal: u64, reviewer_role: &str, version: i128) -> Result<Finding, ReviewError> {
    let JValue::Obj(value) = value else {
        return Err(malformed("finding은 JSON object여야 합니다"));
    };
    // 판 1 블록은 severity 를 실었을 수도 있다(전환기 산출). 두 키 집합 가운데 하나와 정확히 같아야 한다.
    let mut expected = finding_keys(version);
    if version < PM_REVIEW_SEVERITY_MIN_VERSION && key_set_equals(value, &PM_REVIEW_LEGACY_FINDING_KEYS) {
        expected = PM_REVIEW_LEGACY_FINDING_KEYS.to_vec();
    }
    exact_keys(value, &expected, "finding")?;
    let finding_id = nonempty_string(get(value, "id"), "finding.id")?;
    let prefix = finding_id_prefix(reviewer_role)?;
    if !review_id_re().is_match(&finding_id) {
        return Err(malformed(format!(
            "finding.id 형식 불일치: {} (예: {prefix}-001)",
            py_repr_str(&finding_id)
        )));
    }
    assert_id_namespace(&finding_id, reviewer_role, "finding.id")?;
    let classification = nonempty_string(get(value, "class"), "finding.class")?;
    if !PM_REVIEW_CLASSES.contains(&classification.as_str()) {
        return Err(malformed(format!("finding.class 미지원: {}", py_repr_str(&classification))));
    }
    let mut severity = String::new();
    if get(value, "severity").is_some() {
        severity = nonempty_string(get(value, "severity"), "finding.severity")?;
        if !PM_REVIEW_SEVERITIES.contains(&severity.as_str()) {
            return Err(malformed(format!("finding.severity 미지원: {}", py_repr_str(&severity))));
        }
    }
    let Some(JValue::Bool(design_change)) = get(value, "design_change") else {
        return Err(malformed("finding.design_change는 boolean이어야 합니다"));
    };
    let mut fix_contract = None;
    if version >= 3 {
        let Some(JValue::Obj(contract)) = get(value, "fix_contract") else {
            return Err(malformed("finding.fix_contract는 JSON object여야 합니다"));
        };
        exact_keys(contract, &PM_REVIEW_FIX_CONTRACT_KEYS, "finding.fix_contract")?;
        let mut fields = Vec::with_capacity(PM_REVIEW_FIX_CONTRACT_KEYS.len());
        for key in PM_REVIEW_FIX_CONTRACT_KEYS {
            fields.push((key.to_string(), contract_string(get(contract, key), &format!("finding.fix_contract.{key}"))?));
        }
        let command = fields.iter().find(|(key, _)| key == "command").map(|(_, text)| text.as_str());
        assert_verify_command_shape(command.expect("fix_contract 칸에 command 가 있다"), "finding.fix_contract.command")?;
        fix_contract = Some(fields);
    }
    let authority = nonempty_string(get(value, "authority"), "finding.authority")?;
    let evidence = nonempty_string(get(value, "evidence"), "finding.evidence")?;
    let recommendation = nonempty_string(get(value, "recommendation"), "finding.recommendation")?;
    Ok(Finding {
        id: finding_id,
        classification,
        authority,
        evidence,
        recommendation,
        design_change: *design_change,
        reviewer_ordinal,
        severity,
        reviewer_role: reviewer_role.to_string(),
        fix_contract,
    })
}

/// `PMReviewConfirmation`.
#[derive(Debug, Clone, PartialEq)]
pub struct Confirmation {
    pub id: String,
    pub status: String,
    pub evidence: String,
    pub reviewer_ordinal: u64,
    pub reviewer_role: String,
}

/// `_pm_review_parse_confirmation`.
pub fn parse_confirmation(value: &JValue, reviewer_ordinal: u64, reviewer_role: &str) -> Result<Confirmation, ReviewError> {
    let JValue::Obj(value) = value else {
        return Err(malformed("confirmation은 JSON object여야 합니다"));
    };
    exact_keys(value, &PM_REVIEW_CONFIRMATION_KEYS, "confirmation")?;
    let id = nonempty_string(get(value, "id"), "confirmation.id")?;
    assert_id_namespace(&id, reviewer_role, "confirmation.id")?;
    let status = nonempty_string(get(value, "status"), "confirmation.status")?;
    if !PM_REVIEW_CONFIRMATION_STATES.contains(&status.as_str()) {
        return Err(malformed(format!("confirmation.status 미지원: {}", py_repr_str(&status))));
    }
    let evidence = nonempty_string(get(value, "evidence"), "confirmation.evidence")?;
    Ok(Confirmation { id, status, evidence, reviewer_ordinal, reviewer_role: reviewer_role.to_string() })
}

/// `PMReviewDisposition`.
#[derive(Debug, Clone, PartialEq)]
pub struct Disposition {
    pub id: String,
    pub decision: String,
    pub reason: String,
    pub scope: String,
    pub prerequisite: String,
    pub reviewer_ordinal: u64,
    pub reviewer_role: String,
}

/// `_pm_review_parse_disposition`.
pub fn parse_disposition(value: &JValue, reviewer_ordinal: u64, reviewer_role: &str) -> Result<Disposition, ReviewError> {
    let JValue::Obj(value) = value else {
        return Err(malformed("disposition은 JSON object여야 합니다"));
    };
    exact_keys(value, &PM_REVIEW_DISPOSITION_KEYS, "disposition")?;
    let id = nonempty_string(get(value, "id"), "disposition.id")?;
    let decision = nonempty_string(get(value, "decision"), "disposition.decision")?;
    if !PM_REVIEW_DECISIONS.contains(&decision.as_str()) {
        return Err(malformed(format!("disposition.decision 미지원: {}", py_repr_str(&decision))));
    }
    let reason = nonempty_string(get(value, "reason"), "disposition.reason")?;
    let (Some(JValue::Str(scope)), Some(JValue::Str(prerequisite))) = (get(value, "scope"), get(value, "prerequisite"))
    else {
        return Err(malformed("disposition scope/prerequisite는 문자열이어야 합니다"));
    };
    let (scope, prerequisite) = (py_strip(scope).to_string(), py_strip(prerequisite).to_string());
    if decision == "accepted" && scope.is_empty() {
        return Err(malformed(format!("accepted {id}는 허용 scope가 필요합니다")));
    }
    if decision == "rejected" && !scope.is_empty() {
        return Err(malformed(format!("rejected {id}의 허용 scope는 비어야 합니다")));
    }
    if decision == "decision-required" && (!scope.is_empty() || prerequisite.is_empty()) {
        return Err(malformed(format!(
            "decision-required {id}는 빈 scope와 비어 있지 않은 prerequisite가 필요합니다"
        )));
    }
    Ok(Disposition { id, decision, reason, scope, prerequisite, reviewer_ordinal, reviewer_role: reviewer_role.to_string() })
}

/// `_pm_review_disposition_role` — 채널 필드가 없으면 code-reviewer.
pub fn disposition_role(block: &Block) -> Result<String, ReviewError> {
    match block.get(PM_REVIEW_DISPOSITION_ROLE_KEY) {
        None => Ok(INTERNAL_REVIEW_ROLE.to_string()),
        Some(JValue::Str(s)) if REVIEW_ROLES.contains(&s.as_str()) => Ok(s.clone()),
        Some(other) => Err(malformed(format!(
            "disposition {PM_REVIEW_DISPOSITION_ROLE_KEY} 미지원: {}",
            jrepr(other)
        ))),
    }
}

/// `_pm_review_disposition_payload_keys` — 채널 필드가 없는 기존 블록은 그 키를 뺀 집합으로 본다.
pub fn disposition_payload_keys<'a>(block: &Block, base: &[&'a str]) -> Vec<&'a str> {
    if block.has(PM_REVIEW_DISPOSITION_ROLE_KEY) {
        base.to_vec()
    } else {
        base.iter().copied().filter(|k| *k != PM_REVIEW_DISPOSITION_ROLE_KEY).collect()
    }
}

/// `PMReviewVerifyRow` — dev 가 남기는 재현 커맨드 한 행.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifyRow {
    pub id: String,
    pub machine_verifiable: bool,
    pub command: String,
    pub expected: String,
    pub before: String,
    pub reason: String,
}

/// `_pm_review_verify_row_is_unfilled` — `machine_verifiable` 이 bool 이 아닌 객체 행은 아직 선언이 아니다.
pub fn verify_row_is_unfilled(value: &JValue) -> bool {
    matches!(value, JValue::Obj(_)) && !matches!(value.get("machine_verifiable"), Some(JValue::Bool(_)))
}

/// `_pm_review_parse_verify_row`.
pub fn parse_verify_row(value: &JValue) -> Result<VerifyRow, ReviewError> {
    let JValue::Obj(value) = value else {
        return Err(malformed("verify 행은 JSON object여야 합니다"));
    };
    exact_keys(value, &PM_REVIEW_VERIFY_ROW_KEYS, PM_REVIEW_VERIFY_BLOCK)?;
    let id = nonempty_string(get(value, "id"), "verify.id")?;
    assert_any_channel_id(&id, "verify.id")?;
    let Some(JValue::Bool(machine_verifiable)) = get(value, "machine_verifiable") else {
        return Err(malformed("verify.machine_verifiable은 boolean이어야 합니다"));
    };
    let mut raw: Vec<&str> = Vec::with_capacity(PM_REVIEW_VERIFY_FORM_VALUE_KEYS.len());
    for key in PM_REVIEW_VERIFY_FORM_VALUE_KEYS {
        let Some(JValue::Str(text)) = get(value, key) else {
            return Err(malformed("verify.command/expected/before/reason은 문자열이어야 합니다"));
        };
        raw.push(text);
    }
    // 금지 토큰은 공백을 떼기 전의 command 에서 본다(앞뒤 개행이 지워지기 전).
    if *machine_verifiable {
        assert_verify_command_shape(raw[0], &format!("verify {id}.command"))?;
    }
    let (command, expected, before, reason) = (py_strip(raw[0]), py_strip(raw[1]), py_strip(raw[2]), py_strip(raw[3]));
    if *machine_verifiable {
        if command.is_empty() || expected.is_empty() || before.is_empty() {
            return Err(malformed(format!(
                "verify {id}는 machine_verifiable=true 면 command/expected/before 가 필요합니다"
            )));
        }
        if !reason.is_empty() {
            return Err(malformed(format!("verify {id}는 machine_verifiable=true 면 reason이 비어야 합니다")));
        }
        if before == expected {
            return Err(malformed(format!("verify {id}의 before는 expected와 달라야 합니다")));
        }
    } else {
        if !command.is_empty() || !before.is_empty() {
            return Err(malformed(format!(
                "verify {id}는 machine_verifiable=false 면 command/before가 비어야 합니다"
            )));
        }
        if expected.is_empty() {
            return Err(malformed(format!("verify {id}는 expected(무엇이 참이어야 하는가)가 필요합니다")));
        }
        if !PM_REVIEW_VERIFY_REASONS.contains(&reason) {
            return Err(malformed(format!("verify {id}.reason 미지원: {}", py_repr_str(reason))));
        }
    }
    Ok(VerifyRow {
        id,
        machine_verifiable: *machine_verifiable,
        command: command.to_string(),
        expected: expected.to_string(),
        before: before.to_string(),
        reason: reason.to_string(),
    })
}

/// `PMReviewMachineConfirmation` — `round` 는 그 확인이 참조한 developer 라운드 순번.
#[derive(Debug, Clone, PartialEq)]
pub struct MachineConfirmation {
    pub id: String,
    pub status: String,
    pub command: String,
    pub observed: String,
    pub round: u64,
}

/// `_pm_review_parse_machine_confirmation_row`.
pub fn parse_machine_confirmation_row(value: &JValue, round_ordinal: u64) -> Result<MachineConfirmation, ReviewError> {
    let JValue::Obj(value) = value else {
        return Err(malformed("confirmation 행은 JSON object여야 합니다"));
    };
    exact_keys(value, &PM_REVIEW_MACHINE_CONFIRMATION_ROW_KEYS, PM_REVIEW_CONFIRMATION_BLOCK)?;
    let id = nonempty_string(get(value, "id"), "confirmation.id")?;
    assert_any_channel_id(&id, "confirmation.id")?;
    let status = nonempty_string(get(value, "status"), "confirmation.status")?;
    if !PM_REVIEW_CONFIRMATION_STATES.contains(&status.as_str()) {
        return Err(malformed(format!("confirmation.status 미지원: {}", py_repr_str(&status))));
    }
    let command = nonempty_string(get(value, "command"), "confirmation.command")?;
    let observed = nonempty_string(get(value, "observed"), "confirmation.observed")?;
    Ok(MachineConfirmation { id, status, command, observed, round: round_ordinal })
}

// ── 기대값 대조 ──────────────────────────────────────────────────────────
// 기대값 안의 개수는 0 인지 아닌지만 맞춘다(`review_form.py:201~230`). 개수는 앞 글자가 `[\w.\-]` 가 아닌 ASCII
// 숫자 묶음 가운데 뒤에 공백·탭 뒤 `[^\W\d_]` 가 오거나 ASCII 글자가 아닌 `[^\W\d_]` 가 바로 붙은 것이다.
// regex crate 에는 둘러보기가 없어 개수는 손으로 찾고, 출력 쪽의 앞 둘러보기 `(?<![0-9])` 는 기대값이 개수로
// 시작할 때만 앞 글자 하나를 먹는 꼴로 바꾼다. 개수 뒤에는 늘 숫자가 아닌 글자가 오고 가운데 개수 앞 글자도
// 숫자가 아니어서 나머지 둘러보기는 패턴이 이미 보장한다.

/// 기대값 조각 — 글자 그대로, 0 개수, 0 이 아닌 개수.
enum ExpectedPart {
    Literal(String),
    Zero,
    NonZero,
}

fn is_char_in(class: &Regex, c: char) -> bool {
    let mut buffer = [0u8; 4];
    class.is_match(c.encode_utf8(&mut buffer))
}

/// `(?<![\w.\-])` 의 글자 종류.
fn count_boundary_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[\w.\-]\z").unwrap())
}

/// `[^\W\d_]` — 낱말 글자 가운데 숫자·밑줄이 아닌 것.
fn count_unit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[^\W\d_]\z").unwrap())
}

/// `_EXPECTED_COUNT_RE.finditer` 로 나눈 조각.
fn expected_parts(expected: &str) -> Vec<ExpectedPart> {
    let chars: Vec<char> = expected.chars().collect();
    let mut parts = Vec::new();
    let mut last = 0;
    let mut index = 0;
    while index < chars.len() {
        if !chars[index].is_ascii_digit() || (index > 0 && is_char_in(count_boundary_re(), chars[index - 1])) {
            index += 1;
            continue;
        }
        let mut end = index;
        while end < chars.len() && chars[end].is_ascii_digit() {
            end += 1;
        }
        // 숫자 묶음을 줄여도 다음 글자가 숫자라 두 조건 모두 맞지 않는다 — 가장 긴 묶음만 보면 된다.
        let mut after_space = end;
        while after_space < chars.len() && matches!(chars[after_space], ' ' | '\t') {
            after_space += 1;
        }
        let spaced = after_space > end && after_space < chars.len() && is_char_in(count_unit_re(), chars[after_space]);
        let glued = end < chars.len() && !chars[end].is_ascii_alphabetic() && is_char_in(count_unit_re(), chars[end]);
        if spaced || glued {
            parts.push(ExpectedPart::Literal(chars[last..index].iter().collect()));
            let zero = chars[index..end].iter().all(|c| *c == '0');
            parts.push(if zero { ExpectedPart::Zero } else { ExpectedPart::NonZero });
            last = end;
        }
        index = end;
    }
    parts.push(ExpectedPart::Literal(chars[last..].iter().collect()));
    parts
}

/// `expected_match(expected, output)` — 기대값이 출력에 있으면 출력 안 맨 왼쪽 일치의 글자(코드 포인트) 자리
/// [시작, 끝). 빈 기대값은 None.
pub fn expected_match(expected: &str, output: &str) -> Option<(usize, usize)> {
    if expected.is_empty() {
        return None;
    }
    let parts = expected_parts(expected);
    let starts_with_count = matches!(parts.first(), Some(ExpectedPart::Literal(text)) if text.is_empty()) && parts.len() > 1;
    let mut pattern = String::new();
    if starts_with_count {
        pattern.push_str(r"(?:\A|(?P<pre>[^0-9]))");
    }
    for part in &parts {
        match part {
            ExpectedPart::Literal(text) => pattern.push_str(&regex::escape(text)),
            ExpectedPart::Zero => pattern.push_str("0+"),
            ExpectedPart::NonZero => pattern.push_str("0*[1-9][0-9]*"),
        }
    }
    // 글자는 모두 escape 했고 개수 조각은 고정 패턴이라 만들기가 실패하지 않는다.
    let re = Regex::new(&pattern).expect("기대값 정규식");
    let caps = re.captures(output)?;
    let whole = caps.get(0).expect("일치 전체");
    let start = caps.name("pre").map_or(whole.start(), |pre| pre.end());
    let char_offset = |byte: usize| output[..byte].chars().count();
    Some((char_offset(start), char_offset(whole.end())))
}

/// `_pm_review_disposition_rows_for_ordinal` — 그 채널·순번의 PM 판정 (finding ID, 결정) 목록.
fn disposition_rows_for_ordinal(ticket_text: &str, ordinal: u64, role: &str) -> Result<Vec<Disposition>, ReviewError> {
    let label = format!("reviewer {role} ordinal={ordinal}");
    let mut matches: Vec<Block> = Vec::new();
    for block in json_blocks(ticket_text)? {
        if block.kind != PM_REVIEW_DISPOSITION_BLOCK {
            continue;
        }
        let block_ordinal = match block.get("reviewer_ordinal") {
            Some(JValue::Int(i)) if *i >= 0 => Some(*i),
            Some(JValue::BigInt(s)) if !s.starts_with('-') => None,
            _ => return Err(malformed("disposition reviewer_ordinal은 0 이상 정수여야 합니다")),
        };
        let block_role = disposition_role(&block)?;
        if block_ordinal == Some(ordinal as i128) && block_role == role {
            matches.push(block);
        }
    }
    if matches.len() > 1 {
        return Err(malformed(format!("{label} disposition block 중복")));
    }
    let Some(block) = matches.pop() else { return Ok(Vec::new()) };
    version(&block.value, PM_REVIEW_DISPOSITION_BLOCK, &[PM_REVIEW_DISPOSITION_VERSION])?;
    if block.has("finding_zero") {
        exact_keys(
            &block.value,
            &disposition_payload_keys(&block, &PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS),
            PM_REVIEW_DISPOSITION_BLOCK,
        )?;
        if block.get("finding_zero") != Some(&JValue::Str("accepted".into())) {
            return Err(malformed(format!("{label} finding_zero disposition 불일치")));
        }
        return Ok(Vec::new());
    }
    exact_keys(
        &block.value,
        &disposition_payload_keys(&block, &PM_REVIEW_DISPOSITION_PAYLOAD_KEYS),
        PM_REVIEW_DISPOSITION_BLOCK,
    )?;
    let Some(JValue::Arr(raw_rows)) = block.get("dispositions") else {
        return Err(malformed("dispositions는 JSON array여야 합니다"));
    };
    let mut rows = Vec::new();
    for raw in raw_rows {
        rows.push(parse_disposition(raw, ordinal, role)?);
    }
    let mut ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    ids.sort();
    if ids.windows(2).any(|w| w[0] == w[1]) {
        return Err(malformed(format!("{label} disposition ID 중복")));
    }
    Ok(rows)
}

// ── 표시 ────────────────────────────────────────────────────────────────

fn refused_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A<!-- pm-review-refused role=[^\s<>]+ -->\z").unwrap())
}

/// `pm_review_refused_marker_present`.
pub fn refused_marker_present(text: &str) -> bool {
    py_splitlines(text, false).iter().any(|line| refused_line_re().is_match(line))
}

fn summary_section_rows(round: &Round, label: &str, pm_area: &str) -> Result<Vec<String>, ReviewError> {
    let blocks: Vec<Block> = json_blocks(&round.text)?.into_iter().filter(|b| b.kind == PM_REVIEW_BLOCK).collect();
    if blocks.is_empty() {
        return Ok(vec![format!("  {label} versioned block 없음")]);
    }
    if blocks.len() != 1 {
        return Err(malformed(format!(
            "reviewer ordinal={}에는 {PM_REVIEW_BLOCK} block이 정확히 하나여야 합니다",
            round.ordinal
        )));
    }
    let value = &blocks[0].value;
    exact_keys(value, &PM_REVIEW_PAYLOAD_KEYS, PM_REVIEW_BLOCK)?;
    let ver = version(value, PM_REVIEW_BLOCK, &PM_REVIEW_SUPPORTED_VERSIONS)?;
    let (Some(JValue::Arr(raw_findings)), Some(JValue::Arr(raw_confirmations))) =
        (get(value, "findings"), get(value, "confirmations"))
    else {
        return Err(malformed("findings/confirmations는 JSON array여야 합니다"));
    };
    let mut findings = Vec::new();
    for item in raw_findings {
        findings.push(parse_finding(item, round.ordinal, &round.role, ver)?);
    }
    let mut confirmations = Vec::new();
    for item in raw_confirmations {
        confirmations.push(parse_confirmation(item, round.ordinal, &round.role)?);
    }
    let dispositions = disposition_rows_for_ordinal(pm_area, round.ordinal, &round.role)?;
    if findings.is_empty() && confirmations.is_empty() {
        return Ok(vec![format!("  {label} finding 0건")]);
    }
    // dict 컴프리헨션: 같은 ID 는 마지막 값이 남는다.
    let decision = |id: &str| {
        dispositions.iter().rev().find(|d| d.id == id).map(|d| d.decision.clone()).unwrap_or_else(|| "미판정".into())
    };
    let mut rows: Vec<String> = findings
        .iter()
        .map(|f| {
            let severity = if f.severity.is_empty() { PM_REVIEW_SEVERITY_UNSPECIFIED_LABEL } else { &f.severity };
            format!("  {label} {} severity={severity} class={} PM={}", f.id, f.classification, decision(&f.id))
        })
        .collect();
    rows.extend(confirmations.iter().map(|c| format!("  {label} {} 확인={}", c.id, c.status)));
    Ok(rows)
}

/// `render_pm_review_summary` — `board show` 끝의 리뷰 finding 요약(없으면 빈 문자열).
pub fn render_pm_review_summary(ticket_text: &str, rounds: &[Round]) -> String {
    let refused: Vec<(&str, u64)> = rounds
        .iter()
        .filter(|r| refused_marker_present(&r.text))
        .map(|r| (r.role.as_str(), r.ordinal))
        .collect();
    let mut sorted: Vec<&Round> = rounds.iter().collect();
    sorted.sort_by_key(|r| r.ordinal);
    let mut rows = Vec::new();
    for item in sorted {
        if !REVIEW_ROLES.contains(&item.role.as_str()) {
            continue;
        }
        let label = format!("{}[{}]", item.role, item.ordinal);
        if refused.contains(&(item.role.as_str(), item.ordinal)) {
            rows.push(format!("  {label} 돌려받기 거부(판정 범위 제외)"));
            continue;
        }
        match summary_section_rows(item, &label, ticket_text) {
            Ok(r) => rows.extend(r),
            Err(e) => rows.push(format!("  {label} ⚠ 요약 불가: {e}")),
        }
    }
    if rows.is_empty() {
        return String::new();
    }
    format!("-- 리뷰 finding 요약 --\n{}\n", rows.join("\n"))
}

// ── 빈 양식 렌더 (무편집 판정이 같은 렌더와 견준다) ─────────────────────────

/// `_pm_review_render_json` 의 입력 — `Raw` 는 따옴표 없이 낸다(`_PMReviewRawPlaceholder`).
pub enum FormJson {
    Raw(String),
    Str(String),
    Int(i64),
    Bool(bool),
    Arr(Vec<FormJson>),
    Obj(Vec<(String, FormJson)>),
}

pub fn render_json(v: &FormJson) -> String {
    match v {
        FormJson::Raw(s) => s.clone(),
        FormJson::Str(s) => dumps_str(s),
        FormJson::Int(i) => i.to_string(),
        FormJson::Bool(b) => (if *b { "true" } else { "false" }).into(),
        FormJson::Arr(items) => format!("[{}]", items.iter().map(render_json).collect::<Vec<_>>().join(",")),
        FormJson::Obj(entries) => format!(
            "{{{}}}",
            entries.iter().map(|(k, x)| format!("{}:{}", dumps_str(k), render_json(x))).collect::<Vec<_>>().join(",")
        ),
    }
}

fn s(v: &str) -> FormJson {
    FormJson::Str(v.to_string())
}

fn obj(entries: Vec<(&str, FormJson)>) -> FormJson {
    FormJson::Obj(entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// `render_architect_test_skeleton`.
pub fn render_architect_test_skeleton() -> String {
    let row = obj(vec![
        ("id", s("AT-001")),
        ("target", s("<테스트 파일/케이스 또는 검증 대상 · 첫 공백 구분 토큰 하나만 결속한다(여러 파일은 계약 행을 여러 개 쓴다)>")),
        ("command", s("<shell 메타문자 없는 단일 테스트 명령>")),
        ("expected", s("<성공 output에 포함될 짧은 문자열>")),
        ("negative", s("<변경 전 실패하거나 거부돼야 하는 음성 사례>")),
    ]);
    let payload = obj(vec![("version", FormJson::Int(1)), ("tests", FormJson::Arr(vec![row]))]);
    format!("```{ARCHITECT_TEST_BLOCK}\n{}\n```\n", render_json(&payload))
}

/// `render_pm_review_block_skeleton(role, confirmation_ids, next_finding_id)`.
pub fn render_pm_review_block_skeleton(
    role: &str,
    confirmation_ids: &[String],
    next_finding_id: Option<&str>,
) -> Result<String, ReviewError> {
    let placeholder_id = format!("{}-NNN", finding_id_prefix(role)?);
    let finding = obj(vec![
        ("id", s(next_finding_id.filter(|v| !v.is_empty()).unwrap_or(&placeholder_id))),
        ("class", s(&format!("<{}>", PM_REVIEW_CLASSES.join("|")))),
        ("severity", s(&format!("<{}>", PM_REVIEW_SEVERITIES.join("|")))),
        ("authority", s("")),
        ("evidence", s("")),
        ("recommendation", s("")),
        (
            "fix_contract",
            obj(vec![
                ("location", s("<잘못된 코드 위치(file:line 또는 symbol)>")),
                ("failure", s("<현재 잘못된 거동과 재현 조건>")),
                ("design", s("<수정 설계와 보존할 불변식>")),
                ("test", s("<추가할 회귀 테스트 파일/케이스 · 첫 공백 구분 토큰 하나만 결속한다(여러 파일은 계약 행을 여러 개 쓴다)>")),
                ("command", s("<추가 테스트 실행 명령(shell 메타문자 없는 단일 명령)>")),
                ("expected", s("<성공 output에 포함될 짧은 문자열>")),
            ]),
        ),
        ("design_change", FormJson::Bool(false)),
    ]);
    let confirmations: Vec<FormJson> = confirmation_ids
        .iter()
        .map(|id| {
            obj(vec![
                ("id", s(id)),
                ("status", s(&format!("<{}>", PM_REVIEW_CONFIRMATION_STATES.join("|")))),
                ("evidence", s("")),
            ])
        })
        .collect();
    let payload = obj(vec![
        ("version", FormJson::Int(PM_REVIEW_VERSION as i64)),
        ("findings", FormJson::Arr(vec![finding])),
        ("confirmations", FormJson::Arr(confirmations)),
    ]);
    Ok(format!("```{PM_REVIEW_BLOCK}\n{}\n```\n", render_json(&payload)))
}

/// `render_pm_review_verify_skeleton(rows)` — 행 값은 본문에서 되읽은 4칸(프리필).
pub fn render_pm_review_verify_skeleton(rows: &[(String, Vec<(String, String)>)]) -> String {
    let form_rows: Vec<FormJson> = rows
        .iter()
        .map(|(id, prefill)| {
            let mut entries: Vec<(String, FormJson)> = Vec::new();
            for key in PM_REVIEW_VERIFY_ROW_KEYS {
                let value = match key {
                    "id" => s(id),
                    "machine_verifiable" => FormJson::Raw(MACHINE_VERIFIABLE_PLACEHOLDER.into()),
                    other => s(prefill.iter().find(|(k, _)| k == other).map(|(_, v)| v.as_str()).unwrap_or("")),
                };
                entries.push((key.to_string(), value));
            }
            FormJson::Obj(entries)
        })
        .collect();
    let payload = obj(vec![("version", FormJson::Int(1)), ("verifications", FormJson::Arr(form_rows))]);
    format!(
        "<!-- {PM_REVIEW_VERIFY_VALUE_RULES} -->\n```{PM_REVIEW_VERIFY_BLOCK}\n{}\n```\n",
        render_json(&payload)
    )
}

fn machine_verifiable_slot_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(
            r#""machine_verifiable"([ \t]*:[ \t]*){}"#,
            regex::escape(MACHINE_VERIFIABLE_PLACEHOLDER)
        ))
        .unwrap()
    })
}

/// `_pm_review_requote_verify_placeholder` — verify fence 안의 raw placeholder 를 따옴표로 감싼다.
/// 원본 패턴의 `(?<!\\)` 는 바로 앞 글자가 역슬래시인 자리를 건너뛰는 것으로 옮겼다.
pub fn requote_verify_placeholder(text: &str) -> String {
    let open_fence = format!("```{PM_REVIEW_VERIFY_BLOCK}");
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for line in py_splitlines(text, true) {
        let bare = line.trim_end_matches(['\r', '\n']);
        if inside {
            if bare == "```" {
                inside = false;
                out.push_str(line);
            } else {
                out.push_str(&sub_not_after_backslash(line));
            }
        } else {
            if bare == open_fence {
                inside = true;
            }
            out.push_str(line);
        }
    }
    out
}

fn sub_not_after_backslash(line: &str) -> String {
    let re = machine_verifiable_slot_re();
    let mut out = String::new();
    let mut last = 0;
    let mut pos = 0;
    while let Some(caps) = re.captures_at(line, pos) {
        let m = caps.get(0).unwrap();
        if line[..m.start()].ends_with('\\') {
            pos = m.start() + 1;
            while !line.is_char_boundary(pos) {
                pos += 1;
            }
            continue;
        }
        out.push_str(&line[last..m.start()]);
        out.push_str(&format!("\"machine_verifiable\"{}\"{MACHINE_VERIFIABLE_PLACEHOLDER}\"", &caps[1]));
        last = m.end();
        pos = m.end();
    }
    out.push_str(&line[last..]);
    out
}

pub fn concrete_fix_contract_notice() -> String {
    concrete_fix_contract_rule()
}

pub fn next_finding_id_notice(next_id: &str) -> String {
    format!("{NEXT_FINDING_ID_RULE_HEAD}{next_id}{NEXT_FINDING_ID_RULE_TAIL}")
}

pub fn finding_placeholder_id(role: &str) -> Result<String, ReviewError> {
    Ok(format!("{}-NNN", finding_id_prefix(role)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(role: &str, ordinal: u64, text: &str) -> Round {
        Round {
            ordinal,
            role: role.into(),
            file_name: format!("{ordinal:02}-{role}.md"),
            text: text.into(),
            pending: false,
        }
    }

    #[test]
    fn summary_lists_findings_with_pm_decision() {
        let review = "## 리뷰 (code-reviewer · 2026-12-01)\n\n```pm-review-v1\n{\"version\":2,\"findings\":[{\"id\":\"F-001\",\"class\":\"implementation-defect\",\"severity\":\"must-fix\",\"authority\":\"a\",\"evidence\":\"e\",\"recommendation\":\"r\",\"design_change\":false}],\"confirmations\":[]}\n```\n";
        let ticket = "---\nid: T-1\n---\n```pm-review-disposition-v1\n{\"version\":1,\"reviewer_ordinal\":2,\"dispositions\":[{\"id\":\"F-001\",\"decision\":\"accepted\",\"reason\":\"x\",\"scope\":\"s\",\"prerequisite\":\"\"}]}\n```\n";
        let out = render_pm_review_summary(ticket, &[round("developer", 1, "d"), round("code-reviewer", 2, review)]);
        assert_eq!(
            out,
            "-- 리뷰 finding 요약 --\n  code-reviewer[2] F-001 severity=must-fix class=implementation-defect PM=accepted\n"
        );
    }

    #[test]
    fn summary_reports_block_errors_per_round() {
        let bad = "```pm-review-v1\n{\"version\": 2, \"findings\": [], \"confirmations\": [], \"x\": 1}\n```\n";
        let out = render_pm_review_summary("", &[round("code-reviewer", 1, bad), round("code-reviewer", 2, "no block")]);
        assert_eq!(
            out,
            "-- 리뷰 finding 요약 --\n  code-reviewer[1] ⚠ 요약 불가: pm-review-v1 schema 불일치(missing=[], extra=['x'])\n  code-reviewer[2] versioned block 없음\n"
        );
    }

    #[test]
    fn fence_errors() {
        assert_eq!(
            json_blocks("```pm-review-v9\n{}\n```\n").err().unwrap().message,
            "지원하지 않거나 손상된 review fence: '```pm-review-v9'"
        );
        assert_eq!(
            json_blocks("```pm-review-v1\n{\"a\":1}\n").err().unwrap().message,
            "pm-review-v1 block 종료 fence 누락"
        );
        assert_eq!(
            json_blocks("```pm-review-v1\n{\"a\":}\n```\n").err().unwrap().message,
            "pm-review-v1 JSON 파싱 실패: Expecting value: line 1 column 6 (char 5)"
        );
    }

    #[test]
    fn review_error_carries_code_and_message() {
        let error = json_blocks("```pm-review-v1\n{\"a\":1}\n").err().expect("종료 fence 누락");
        assert_eq!(error.code, ReviewErrorCode::Malformed);
        assert_eq!(error.code.as_str(), "malformed");
        assert!(error.channels.is_empty());
        assert!(!error.json_too_deep);
        // 깊이 초과(객체 1 + 배열 128 = 129)는 손상 글은 그대로이고 표시만 더해진다(형식 실패를 접는 자리가 이 표시로
        // 오류를 올린다). 전체 깊이 128 은 읽는다.
        let deep = format!("```pm-review-v1\n{{\"a\":{}{}}}\n```\n", "[".repeat(128), "]".repeat(128));
        let deep_error = json_blocks(&deep).err().expect("깊이 초과");
        assert_eq!(deep_error.code, ReviewErrorCode::Malformed);
        assert!(deep_error.json_too_deep);
        assert_eq!(deep_error.message, "pm-review-v1 JSON 파싱 실패: JSON 겹침 깊이가 128 을 넘는다: line 1 column 133 (char 132)");
        let shallow = format!("```pm-review-v1\n{{\"a\":{}{}}}\n```\n", "[".repeat(127), "]".repeat(127));
        assert!(json_blocks(&shallow).is_ok());
        let broken = json_blocks("```pm-review-v1\n{\"a\":}\n```\n").err().expect("디코드 오류");
        assert!(!broken.json_too_deep);
        // 표시 글은 Python `str(exc)` 와 같이 글만이다.
        assert_eq!(error.to_string(), "pm-review-v1 block 종료 fence 누락");
        let codes = [
            ReviewErrorCode::Unsealed,
            ReviewErrorCode::Malformed,
            ReviewErrorCode::Pending,
            ReviewErrorCode::DecisionRequired,
            ReviewErrorCode::RepeatedUnresolved,
        ];
        let names: Vec<&str> = codes.iter().map(ReviewErrorCode::as_str).collect();
        assert_eq!(names, ["unsealed", "malformed", "pending", "decision-required", "repeated-unresolved"]);
    }

    #[test]
    fn lone_surrogate_block_is_malformed() {
        // Python 은 읽고 다음 검사로 가지만 Rust 글은 짝 없는 대리 코드를 담지 못한다(다른 동작 1).
        for kind in [PM_REVIEW_BLOCK, PM_REVIEW_VERIFY_BLOCK] {
            let error = json_blocks(&format!("```{kind}\n{{\"a\":\"\\ud800\"}}\n```\n")).err().expect("대리 코드 손상");
            assert_eq!(error.code, ReviewErrorCode::Malformed);
            assert_eq!(error.message, format!("{kind} JSON 파싱 실패: 짝 없는 대리 코드 \\ud800 는 지원하지 않는다"));
        }
        // 짝이 맞는 대리 코드는 한 글자로 읽는다.
        let blocks = json_blocks("```pm-review-v1\n{\"a\":\"\\ud83d\\ude00\"}\n```\n").unwrap();
        assert_eq!(blocks[0].value[0].1, JValue::Str("\u{1f600}".into()));
    }

    #[test]
    fn requote_only_inside_verify_fence() {
        let text = "x \"machine_verifiable\": <true|false>\n```pm-review-verify-v1\n{\"machine_verifiable\": <true|false>,\"b\":\"\\\"machine_verifiable\\\":<true|false>\"}\n```\n";
        let out = requote_verify_placeholder(text);
        assert!(out.starts_with("x \"machine_verifiable\": <true|false>\n"));
        assert!(out.contains("{\"machine_verifiable\": \"<true|false>\","));
        assert!(out.contains("\\\"machine_verifiable\\\":<true|false>"));
    }
}
