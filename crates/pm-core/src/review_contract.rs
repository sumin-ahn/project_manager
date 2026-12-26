//! 설계와 리뷰의 계약 문법 (Python `domain/review_contract.py`): 거부 표시 줄, 회신 블록 검증과 돌려받기 문제, 내부 리뷰 형식
//! 머리말, 시험 계약 대상, architect 시험 계약, 판정 빈 양식, 수락 목록 글, verify 빈 양식 글, 관측 발췌, 기계 확인 절 그리기와
//! 합치기.
//!
//! 파일·프로세스·시계를 건드리지 않는다. 블록 JSON 의 깊이 초과는 언제나 엔진 오류다(사유 글로 접지 않는다, 다른 동작 D8).
//! 시험만 쓰던 `collect_confirmable_finding_ids`·`ADDITIONAL_REVIEWER_REFUSED_LINE` 은 옮기지 않는다(C5).

use crate::delegate_errors::DelegateError;
use crate::delegate_run_rules::{contract_target_path, is_architect_test_id};
use crate::exit::EngineError;
use crate::review::{
    assert_verify_command_shape, exact_keys, nonempty_string, expected_match, json_blocks, malformed,
    parse_machine_confirmation_row, refused_marker_present, render_architect_test_skeleton, render_json, s, version, Block,
    FormJson, MachineConfirmation, ReviewError, ReviewErrorCode, ARCHITECT_TEST_BLOCK, ARCHITECT_TEST_NO_TESTS_REASON_KEY,
    ARCHITECT_TEST_PAYLOAD_KEYS, ARCHITECT_TEST_ROW_KEYS, ARCHITECT_TEST_SKELETON_FIELDS, ARCHITECT_TEST_VERSION, PM_REVIEW_BLOCK, PM_REVIEW_CONFIRMATION_BLOCK,
    PM_REVIEW_CONFIRMATION_RESOLVED, PM_REVIEW_CONFIRMATION_STATES, PM_REVIEW_DISPOSITION_BLOCK, PM_REVIEW_DISPOSITION_KEYS,
    PM_REVIEW_DISPOSITION_PAYLOAD_KEYS, PM_REVIEW_DISPOSITION_ROLE_KEY, PM_REVIEW_DISPOSITION_VERSION,
    PM_REVIEW_EXISTING_TEST_PREFIX, PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS, PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS,
    PM_REVIEW_MACHINE_CONFIRMATION_ROW_KEYS, PM_REVIEW_MACHINE_CONFIRMATION_VERSION, PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND,
    PM_REVIEW_PM_OWNED_SCOPE_PREFIX, PM_REVIEW_REFUSED_MARKER, PM_REVIEW_VERIFY_BLOCK, PM_REVIEW_VERIFY_GAP_REASON,
    PM_REVIEW_VERIFY_PM_OWNED_REASON, REVIEW_ROLES, INTERNAL_REVIEW_ROLE,
};
use crate::review_state::{
    block_for_round, collect_review_finding_declarations, collect_review_finding_ids, disposition_rows_for_ordinal,
    parse_pm_review_accepted, parse_review_block, review_engine_error, surface_rounds, ReviewAccepted, VerifyTemplate,
};
use crate::review_verdict::{canonical_verdict_forms, NONE_ITEM_TOKENS, PASS_VERDICT_TOKENS, REJECT_VERDICT_TOKENS};
use crate::round_rules::Round;
use crate::slot_git_rules::py_split_first_whitespace;
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list, py_rstrip, py_splitlines};
use pm_pycompat::pyjson::{dumps, loads_rejecting_duplicates, JValue, JsonErrorKind, JsonLayout};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// 깊이 초과 엔진 오류 이름(리뷰 상태와 같다).
const DEPTH_ERROR_NAME: &str = "깊이 초과";
/// 내부 리뷰 형식 머리말의 must-fix 절 표준 제목.
const INTERNAL_MUST_FIX_CANONICAL_HEADER: &str = "## must-fix";
/// 관측 발췌를 줄인 자리 표시.
const PM_REVIEW_OBSERVED_ELLIPSIS: &str = "…";
/// 관측값 발췌 상한(글자).
pub const PM_REVIEW_CONFIRMATION_OBSERVED_LIMIT: usize = 2000;
/// 명세 PM 영역에 기입하는 기계 확인 절 제목.
pub const PM_REVIEW_CONFIRMATION_SECTION: &str = "## PM 기계 확인";
/// 판정 빈 양식의 판정 자리표시.
const DECISION_PLACEHOLDER: &str = "<accepted|rejected>";
/// 확인 빈 양식의 관측값 자리표시.
const OBSERVED_PLACEHOLDER: &str = "<관측값>";
/// finding 0건 라운드의 판정 값.
const FINDING_ZERO_KEY: &str = "finding_zero";
const FINDING_ZERO_ACCEPTED: &str = "accepted";

/// 계약 함수의 실패 — 리뷰 오류(깊이 초과 아님), 위임 오류, 엔진 오류(깊이 초과 등). Python 에서 `PMReviewError` 는
/// `DelegateError` 의 하위형이라 받는 쪽은 앞의 둘을 같은 갈래로 다룬다.
#[derive(Debug)]
pub enum ContractError {
    Review(ReviewError),
    Delegate(DelegateError),
    Engine(EngineError),
}

impl ContractError {
    /// Python `str(exc)`.
    pub fn message(&self) -> &str {
        match self {
            ContractError::Review(error) => &error.message,
            ContractError::Delegate(error) => error.message(),
            ContractError::Engine(error) => &error.detail,
        }
    }

    /// 리뷰 오류면 그 코드(Python 이 `PMReviewError` 만 따로 받는 자리).
    pub fn review_code(&self) -> Option<ReviewErrorCode> {
        match self {
            ContractError::Review(error) => Some(error.code),
            _ => None,
        }
    }
}

impl std::fmt::Display for ContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl From<ReviewError> for ContractError {
    fn from(error: ReviewError) -> Self {
        if error.json_too_deep {
            ContractError::Engine(review_engine_error(error))
        } else {
            ContractError::Review(error)
        }
    }
}

impl From<DelegateError> for ContractError {
    fn from(error: DelegateError) -> Self {
        ContractError::Delegate(error)
    }
}

impl From<ContractError> for EngineError {
    fn from(error: ContractError) -> Self {
        match error {
            ContractError::Review(error) => review_engine_error(error),
            ContractError::Delegate(error) => error.into(),
            ContractError::Engine(error) => error,
        }
    }
}

/// `raise DelegateError(str(exc))` — 리뷰 오류를 위임 오류로(깊이 초과는 엔진 오류).
fn as_delegate(error: ReviewError) -> ContractError {
    if error.json_too_deep {
        ContractError::Engine(review_engine_error(error))
    } else {
        ContractError::Delegate(DelegateError::new(error.message))
    }
}

/// 깊이 초과만 엔진 오류로 올리고 나머지 리뷰 오류는 사유 글로(함수 계약의 값).
fn reason_unless_deep(error: ReviewError) -> Result<String, EngineError> {
    if error.json_too_deep {
        return Err(review_engine_error(error));
    }
    Ok(error.message)
}

fn pending(message: String) -> ReviewError {
    ReviewError { code: ReviewErrorCode::Pending, ..malformed(message) }
}

// ── 거부 표시 ────────────────────────────────────────────────────────────

/// `pm_review_refused_line(role)` — 그 역할 라운드에 붙는 표시 줄.
pub fn pm_review_refused_line(role: &str) -> String {
    format!("<!-- {PM_REVIEW_REFUSED_MARKER} role={role} -->")
}

/// `_round_text_with_refused_marker` — 표시를 끝 줄로 붙인 본문. 글에 `\r\n` 이 있으면 CRLF, 아니면 LF 로 붙인다.
pub fn round_text_with_refused_marker(text: &str, role: &str) -> String {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let separator = if text.ends_with(['\n', '\r']) { "" } else { newline };
    format!("{text}{separator}{}{newline}", pm_review_refused_line(role))
}

/// `_round_text_without_refused_marker` — 글 끝의 그 역할 표시(뒤 줄 끝 포함)를 뗀 본문.
pub fn round_text_without_refused_marker<'a>(text: &'a str, role: &str) -> &'a str {
    let line = pm_review_refused_line(role);
    for terminator in ["\r\n", "\n", ""] {
        if let Some(rest) = text.strip_suffix(format!("{line}{terminator}").as_str()) {
            return rest;
        }
    }
    text
}

// ── 회신 블록 검증 ────────────────────────────────────────────────────────

/// 검증을 지난 회신 블록의 원래 finding ID 와 confirmation ID(나온 차례).
struct ReplyIds {
    findings: Vec<String>,
    confirmations: Vec<String>,
}

/// 블록 배열 칸의 원래 `id` 글(검증이 객체·글을 확인한 뒤라 모두 있다).
fn raw_ids(block: &Block, key: &str) -> Vec<String> {
    match block.get(key) {
        Some(JValue::Arr(items)) => items.iter().filter_map(|item| item.get("id").and_then(JValue::as_str)).map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

/// `validate_review_block` 본문 — 통과면 Ok(Ok(ID)), 위반이면 Ok(Err(사유)). 깊이 초과만 엔진 오류.
fn checked_reply(reply_text: &str, reviewer_role: &str) -> Result<Result<ReplyIds, String>, EngineError> {
    let blocks = match json_blocks(reply_text) {
        Ok(blocks) => blocks,
        Err(error) => return reason_unless_deep(error).map(Err),
    };
    if blocks.iter().any(|block| block.kind == PM_REVIEW_DISPOSITION_BLOCK) {
        return Ok(Err(format!(
            "리뷰어 산출에 {PM_REVIEW_DISPOSITION_BLOCK} 이 있습니다 — PM 판정 블록은 라운드 파일 밖 명세(PM 영역)가 소유합니다"
        )));
    }
    let reviews: Vec<&Block> = blocks.iter().filter(|block| block.kind == PM_REVIEW_BLOCK).collect();
    let [review] = reviews.as_slice() else {
        return Ok(Err(format!("{PM_REVIEW_BLOCK} block 이 정확히 하나가 아닙니다(발견 {}개)", reviews.len())));
    };
    let (findings, confirmations) = match parse_review_block(review, 0, reviewer_role) {
        Ok(parsed) => parsed,
        Err(error) => return reason_unless_deep(error).map(Err),
    };
    let ids: Vec<&str> = findings.iter().map(|item| item.id.as_str()).chain(confirmations.iter().map(|item| item.id.as_str())).collect();
    let duplicated: BTreeSet<&str> = ids.iter().copied().filter(|id| ids.iter().filter(|other| *other == id).count() > 1).collect();
    if !duplicated.is_empty() {
        return Ok(Err(format!(
            "finding/confirmation ID 중복: {} — 기존 finding 은 `confirmations` 로만 참조하고 `findings` 에는 신규 ID 만 씁니다",
            duplicated.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(Ok(ReplyIds { findings: raw_ids(review, "findings"), confirmations: raw_ids(review, "confirmations") }))
}

/// `validate_review_block(reply_text, reviewer_role)` — 리뷰 산출의 `pm-review-v1` 블록 검증(위반 사유 또는 None). 블록 JSON
/// 깊이 초과는 엔진 오류다(D8).
pub fn validate_review_block(reply_text: &str, reviewer_role: &str) -> Result<Option<String>, EngineError> {
    Ok(checked_reply(reply_text, reviewer_role)?.err())
}

/// `review_collect_problem(reply_text, ticket_text, rounds, reviewer_role)` — 리뷰 산출을 라운드로 돌려받아도 되는지(위반 사유 또는
/// None). 엔진 전용 표시 선언, 블록 규칙 위반, 이미 있는 finding ID 재선언, 판정 범위에 없는 confirmation 대상을 본다.
pub fn review_collect_problem(
    reply_text: &str,
    ticket_text: &str,
    rounds: &[Round],
    reviewer_role: &str,
) -> Result<Option<String>, EngineError> {
    if refused_marker_present(reply_text) {
        return Ok(Some(format!(
            "엔진 전용 표시({PM_REVIEW_REFUSED_MARKER})를 회신이 선언했습니다 — 그 줄은 라운드를 판정 범위에서 빼므로 산출이 스스로 쓸 수 없습니다"
        )));
    }
    let reply = match checked_reply(reply_text, reviewer_role)? {
        Ok(reply) => reply,
        Err(reason) => return Ok(Some(reason)),
    };
    let mut existing = collect_review_finding_ids(ticket_text, reviewer_role).map_err(review_engine_error)?;
    for item in rounds {
        // 빈 양식 그대로인 라운드와 표시가 붙은 라운드의 ID 는 엔진이 넣은 자리표시라 선언이 아니다.
        if item.pending || refused_marker_present(&item.text) {
            continue;
        }
        existing.extend(collect_review_finding_ids(&item.text, reviewer_role).map_err(review_engine_error)?);
    }
    let collisions: BTreeSet<&String> = reply.findings.iter().filter(|id| existing.contains(*id)).collect();
    if !collisions.is_empty() {
        return Ok(Some(format!(
            "finding ID 재선언: {} — 티켓에 이미 있는 ID 라 이 라운드를 돌려받지 않았습니다(다음 라운드에서 새 ID 로 다시 내십시오)",
            collisions.into_iter().map(String::as_str).collect::<Vec<_>>().join(", ")
        )));
    }
    let declared = collect_review_finding_declarations(reviewer_role, rounds, None).map_err(review_engine_error)?;
    let missing: BTreeSet<&String> = reply.confirmations.iter().filter(|id| !declared.contains(*id)).collect();
    if !missing.is_empty() {
        return Ok(Some(format!(
            "confirmation 대상 finding 부재: {} — 티켓 판정 범위에 없는 ID 라 이 라운드를 돌려받지 않았습니다(존재하지 않는 ID 이거나 돌려받지 않은 산출의 ID 입니다 · 다음 라운드에서 실재하는 ID 로 다시 내십시오)",
            missing.into_iter().map(String::as_str).collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(None)
}

// ── 내부 리뷰 형식 머리말 ─────────────────────────────────────────────────

/// `_internal_verdict_declaration_forms` 의 한 쪽 — 허용 토큰을 (ASCII 여부, 소문자, 원문) 차례로 `판정: <토큰>`.
fn verdict_declarations(tokens: &[&str]) -> Vec<String> {
    let mut ordered: Vec<&str> = tokens.to_vec();
    ordered.sort_by_key(|token| (token.is_ascii(), token.to_lowercase(), token.to_string()));
    ordered.into_iter().map(|token| format!("판정: {token}")).collect()
}

/// `_internal_review_format_preamble` — 내부 리뷰어가 보는 산출 계약. 판정·0건 파서 토큰에서 만든다.
pub fn internal_review_format_preamble() -> String {
    let quoted = |forms: Vec<String>| forms.into_iter().map(|form| format!("`{form}`")).collect::<Vec<_>>().join(", ");
    let pass_examples = quoted(verdict_declarations(&PASS_VERDICT_TOKENS));
    let reject_examples = quoted(verdict_declarations(&REJECT_VERDICT_TOKENS));
    let (canonical_pass, canonical_reject) = canonical_verdict_forms();
    let none_examples = NONE_ITEM_TOKENS.iter().map(|token| format!("`- {token}`")).collect::<Vec<_>>().join(", ");
    let canonical_none = format!("- {}", NONE_ITEM_TOKENS[0]);
    format!(
        "내부 리뷰 산출 형식(판정 파서 계약):\n- 판정 선언은 행 선두에 `{canonical_pass}` 또는 `{canonical_reject}`로 정확히 한 번 쓴다. 강조·헤딩 접두는 허용하지만 인용문·코드펜스 안 선언은 판정으로 세지 않는다.\n- must-fix 절은 markdown 제목 `{INTERNAL_MUST_FIX_CANONICAL_HEADER}`로 열고 목록으로 쓴다. 0건이면 표준형 `{canonical_none}` 한 항목을 남긴다(파서가 같은 원천에서 받는 0건 항목: {none_examples}). 산문 `must-fix 없습니다`는 0건으로 읽히지 않는다.\n- 판정 낱말은 파서 허용 토큰 중 하나만 쓰며 통과·반려 또는 허용 밖 낱말을 섞지 않는다(통과 허용형: {pass_examples}; 반려 허용형: {reject_examples}).\n- 같은 code-reviewer 사본 절에 section-add가 만든 리뷰 빈 양식을 그대로 채운다. 키·상태·분류를 다시 쓰거나 빈 양식 밖 schema를 만들지 않는다."
    )
}

// ── 시험 계약 대상 ───────────────────────────────────────────────────────

/// `ContractTarget` — 계약 대상 첫 토큰의 경로. `in_tree` 면 `path` 는 트리 안 정규화 경로다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractTarget {
    pub path: String,
    pub in_tree: bool,
}

/// `_contract_test_requirement` 의 결과 — 기존 시험 재실행, 이번에 바꾸는 시험, 시험 경로 없는 지적.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractTestRequirement {
    Existing(ContractTarget),
    Changed(ContractTarget),
    Location,
}

/// `_CONTRACT_DRIVE_ABSOLUTE_RE.match` — `\` 를 `/` 로 바꾼 뒤의 드라이브 절대 경로(`C:/…`).
fn drive_absolute_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z]:/").unwrap())
}

/// Python `posixpath.normpath(path)` 의 상대 경로 몫 — 부르는 곳(`first_token_target`)이 `/` 로 시작하는 경로를 먼저 트리 밖
/// 대상으로 돌려보내므로 상대 경로만 받는다.
fn normalize_relative_posix_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part != ".." || parts.is_empty() || parts.last() == Some(&"..") {
            parts.push(part);
        } else {
            parts.pop();
        }
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// 값의 첫 토큰 경로 — 구분자(`/`·`\`)가 없으면 None.
fn first_token_target(value: &str) -> Option<ContractTarget> {
    let raw = py_split_first_whitespace(value).and_then(|(token, _)| contract_target_path(token)).map_or("", |path| path.trim_end_matches('.'));
    if !raw.contains(['/', '\\']) {
        return None;
    }
    let posix = raw.replace('\\', "/");
    if posix.starts_with('/') || drive_absolute_re().is_match(&posix) {
        return Some(ContractTarget { path: raw.to_string(), in_tree: false });
    }
    let normalized = normalize_relative_posix_path(&posix);
    if normalized == ".." || normalized.starts_with("../") {
        return Some(ContractTarget { path: raw.to_string(), in_tree: false });
    }
    Some(ContractTarget { path: normalized, in_tree: true })
}

fn not_a_path_error(value: &str, field: &str) -> DelegateError {
    DelegateError::new(format!("{field}의 첫 토큰이 경로가 아닙니다(구분자 / 가 든 경로, 최상위 파일은 ./이름): {}", py_repr_str(value)))
}

/// `_contract_target(value, field, required)` — 값의 첫 토큰 경로. 구분자(`/`·`\`)가 없으면 경로가 아니다(`required` 면 거부, 아니면
/// None). 절대 경로와 `..` 로 트리를 나가는 경로는 `in_tree` 가 거짓이다.
pub fn contract_target(value: &str, field: &str, required: bool) -> Result<Option<ContractTarget>, DelegateError> {
    match first_token_target(value) {
        None if required => Err(not_a_path_error(value, field)),
        target => Ok(target),
    }
}

/// `_contract_test_requirement(value, field, required)` — 계약 대상 칸이 이번 라운드에 요구하는 것.
pub fn contract_test_requirement(value: &str, field: &str, required: bool) -> Result<ContractTestRequirement, DelegateError> {
    if let Some((first, rest)) = py_split_first_whitespace(value).filter(|(first, _)| first.starts_with(PM_REVIEW_EXISTING_TEST_PREFIX)) {
        let path = match rest {
            Some(path) if first == PM_REVIEW_EXISTING_TEST_PREFIX => path,
            _ => {
                return Err(DelegateError::new(format!(
                    "{field}는 {PM_REVIEW_EXISTING_TEST_PREFIX} 다음에 공백과 테스트 경로가 필요합니다"
                )))
            }
        };
        let target = first_token_target(path).ok_or_else(|| not_a_path_error(path, field))?;
        return Ok(ContractTestRequirement::Existing(target));
    }
    Ok(match contract_target(value, field, required)? {
        Some(target) => ContractTestRequirement::Changed(target),
        None => ContractTestRequirement::Location,
    })
}

// ── architect 시험 계약 ──────────────────────────────────────────────────

/// `ArchitectTest` — 계약 행 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchitectTest {
    pub id: String,
    pub target: String,
    pub command: String,
    pub expected: String,
    pub negative: String,
}

/// Python `payload.get("version") != 1` 이 거짓인 값(`True`·`1.0` 도 1 과 같다).
fn equals_architect_version(value: Option<&JValue>) -> bool {
    match value {
        Some(JValue::Int(number)) => *number == ARCHITECT_TEST_VERSION,
        Some(JValue::Bool(flag)) => i128::from(*flag) == ARCHITECT_TEST_VERSION,
        Some(JValue::Float(number)) => *number == ARCHITECT_TEST_VERSION as f64,
        _ => false,
    }
}

fn delegate(message: impl Into<String>) -> ContractError {
    ContractError::Delegate(DelegateError::new(message))
}

/// `parse_architect_tests(text)` — architect 라운드의 시험 계약을 엄격하게 읽는다. 블록이 없거나 빈 양식 그대로면 None, 사유 있는
/// "시험 없음" 이면 Some(빈 목록). 블록 JSON 깊이 초과는 엔진 오류다(D8).
pub fn parse_architect_tests(text: &str) -> Result<Option<Vec<ArchitectTest>>, ContractError> {
    let lines = py_splitlines(text, false);
    let opening = format!("```{ARCHITECT_TEST_BLOCK}");
    let openings: Vec<usize> = lines.iter().enumerate().filter(|(_, line)| **line == opening).map(|(index, _)| index).collect();
    let malformed_lines = lines.iter().any(|line| line.contains(ARCHITECT_TEST_BLOCK) && *line != opening);
    if openings.is_empty() && !malformed_lines {
        return Ok(None);
    }
    let [start] = openings.as_slice() else {
        return Err(delegate(format!("architect 테스트 계약은 `{ARCHITECT_TEST_BLOCK}` block 정확히 1개여야 합니다")));
    };
    if malformed_lines {
        return Err(delegate(format!("architect 테스트 계약은 `{ARCHITECT_TEST_BLOCK}` block 정확히 1개여야 합니다")));
    }
    let start = *start;
    let Some(end) = lines.iter().skip(start + 1).position(|line| *line == "```").map(|offset| start + 1 + offset) else {
        return Err(delegate("architect 테스트 계약 종료 fence가 없습니다"));
    };
    if format!("{}\n", lines[start..=end].join("\n")) == render_architect_test_skeleton() {
        return Ok(None);
    }
    let inner = &lines[start + 1..end];
    if inner.iter().any(|line| line.starts_with("```")) {
        return Err(delegate("architect 테스트 계약 안에 중첩 fence가 있습니다"));
    }
    let payload = match loads_rejecting_duplicates(&inner.join("\n")) {
        Ok(payload) => payload,
        Err(error) if error.kind == JsonErrorKind::TooDeep => {
            return Err(ContractError::Engine(EngineError::new(DEPTH_ERROR_NAME, format!("architect 테스트 계약 JSON 파싱 실패: {error}"))))
        }
        Err(error) => return Err(delegate(format!("architect 테스트 계약 JSON 파싱 실패: {error}"))),
    };
    let JValue::Obj(payload) = payload else {
        return Err(delegate("architect 테스트 계약 payload는 JSON object여야 합니다"));
    };
    let has_reason = payload.iter().any(|(key, _)| key == ARCHITECT_TEST_NO_TESTS_REASON_KEY);
    let mut payload_keys: Vec<&str> = ARCHITECT_TEST_PAYLOAD_KEYS.to_vec();
    if has_reason {
        payload_keys.push(ARCHITECT_TEST_NO_TESTS_REASON_KEY);
    }
    exact_keys(&payload, &payload_keys, ARCHITECT_TEST_BLOCK).map_err(as_delegate)?;
    let field = |key: &str| payload.iter().find(|(name, _)| name == key).map(|(_, value)| value);
    if !equals_architect_version(field("version")) {
        return Err(delegate(format!("architect 테스트 계약 version은 {ARCHITECT_TEST_VERSION}이어야 합니다")));
    }
    let Some(JValue::Arr(raw_tests)) = field("tests") else {
        return Err(delegate("architect 테스트 계약 tests는 JSON 배열이어야 합니다"));
    };
    if !raw_tests.is_empty() && has_reason {
        return Err(delegate(format!(
            "architect 테스트 계약에 필수 테스트가 있으면 {ARCHITECT_TEST_NO_TESTS_REASON_KEY} 를 쓸 수 없습니다"
        )));
    }
    if raw_tests.is_empty() {
        if !has_reason {
            return Err(delegate(format!(
                "architect 테스트 계약에는 필수 테스트가 1건 이상 필요합니다. 붙일 시험이 없으면 tests 를 빈 배열로 두고 {ARCHITECT_TEST_NO_TESTS_REASON_KEY} 에 사유를 적습니다"
            )));
        }
        // 빈 양식인지는 엔진이 깐 빈 양식과의 대조(위 `render_architect_test_skeleton`)로만 본다 — 꺾쇠 낱말이 든 글을 자리표시로
        // 보지 않는다(R4-08 PM 판단 2026-12-11, Python 판은 `<worktree>` 가 든 음성 사례를 거부했다).
        nonempty_string(field(ARCHITECT_TEST_NO_TESTS_REASON_KEY), &format!("architect {ARCHITECT_TEST_NO_TESTS_REASON_KEY}"))
            .map_err(as_delegate)?;
        return Ok(Some(Vec::new()));
    }
    let mut tests: Vec<ArchitectTest> = Vec::new();
    for raw in raw_tests {
        let JValue::Obj(row) = raw else {
            return Err(delegate("architect test 행은 JSON object여야 합니다"));
        };
        exact_keys(row, &ARCHITECT_TEST_ROW_KEYS, "architect test").map_err(as_delegate)?;
        let mut values: [String; ARCHITECT_TEST_ROW_KEYS.len()] = Default::default();
        for (slot, key) in values.iter_mut().zip(ARCHITECT_TEST_ROW_KEYS) {
            let value = row.iter().find(|(name, _)| name == key).map(|(_, value)| value);
            *slot = nonempty_string(value, &format!("architect test.{key}")).map_err(as_delegate)?;
            // 칸이 빈 양식인지는 엔진이 깐 빈 양식 글과 같은지로만 본다(꺾쇠 낱말이 든 다른 글은 값).
            if ARCHITECT_TEST_SKELETON_FIELDS.iter().any(|(name, text)| *name == key && slot.as_str() == *text) {
                return Err(delegate(format!("architect test.{key}를 placeholder가 아닌 실값으로 채워야 합니다")));
            }
        }
        let [id, target, command, expected, negative] = values;
        if !is_architect_test_id(&id) {
            return Err(delegate(format!("architect test.id 형식 불일치: {}", py_repr_str(&id))));
        }
        if tests.iter().any(|test| test.id == id) {
            return Err(delegate(format!("architect test.id 중복: {id}")));
        }
        assert_verify_command_shape(&command, &format!("architect test {id}.command")).map_err(as_delegate)?;
        contract_test_requirement(&target, &format!("architect test {id}.target"), true)?;
        tests.push(ArchitectTest { id, target, command, expected, negative });
    }
    Ok(Some(tests))
}

// ── 판정 빈 양식 ─────────────────────────────────────────────────────────

/// `json.dumps(value)` 와 같은 빈 양식 값(판정 블록의 원래 행 값을 다듬지 않고 다시 쓴다).
fn form_value(value: &JValue) -> FormJson {
    match value {
        JValue::Str(text) => FormJson::Str(text.clone()),
        JValue::Int(number) => FormJson::Int(*number),
        JValue::Bool(flag) => FormJson::Bool(*flag),
        JValue::Arr(items) => FormJson::Arr(items.iter().map(form_value).collect()),
        JValue::Obj(entries) => FormJson::Obj(entries.iter().map(|(key, item)| (key.clone(), form_value(item))).collect()),
        other => FormJson::Raw(dumps(other, JsonLayout::OneLine)),
    }
}

/// `_pm_review_form_object(keys, values)` — 키 차례 그대로, 없는 키는 빈 글.
fn form_object(keys: &[&str], values: &[(String, FormJson)]) -> FormJson {
    FormJson::Obj(
        keys.iter()
            .map(|key| {
                let value = values.iter().find(|(name, _)| name == key).map_or_else(|| s(""), |(_, value)| value.clone());
                (key.to_string(), value)
            })
            .collect(),
    )
}

fn pair(key: &str, value: FormJson) -> (String, FormJson) {
    (key.to_string(), value)
}

fn ordinal_value(ordinal: u64) -> FormJson {
    FormJson::Int(i128::from(ordinal))
}

/// `render_pm_review_disposition_template(ticket_text, rounds, reviewer_ordinal, reviewer_role)` — 기존 판정 행을 그대로 두고
/// 미판정 finding 행을 채운 PM 판정 빈 양식. 역할을 주지 않으면 판정 범위 마지막 라운드의 채널, 순번을 주지 않으면 그 채널의
/// 마지막 판정 범위 라운드다.
pub fn render_pm_review_disposition_template(
    ticket_text: &str,
    rounds: &[Round],
    reviewer_ordinal: Option<u64>,
    reviewer_role: Option<&str>,
) -> Result<String, ContractError> {
    let review_rounds = surface_rounds(rounds);
    let role = match reviewer_role {
        None => review_rounds.last().map_or(INTERNAL_REVIEW_ROLE, |item| item.role.as_str()),
        Some(role) if REVIEW_ROLES.contains(&role) => role,
        Some(role) => return Err(malformed(format!("review 채널이 아닌 역할: {role}")).into()),
    };
    let sections: Vec<&Round> = review_rounds.iter().copied().filter(|item| item.role == role).collect();
    let section = match (reviewer_ordinal, sections.last()) {
        (_, None) => return Err(malformed(format!("{role} 라운드가 없습니다")).into()),
        (None, Some(last)) => *last,
        (Some(ordinal), Some(_)) => match sections.iter().find(|item| item.ordinal == ordinal) {
            Some(found) => *found,
            None => return Err(malformed(format!("{role} ordinal={ordinal} 라운드가 없습니다")).into()),
        },
    };
    let ordinal = section.ordinal;
    let block = block_for_round(ordinal, &section.text)?;
    let (findings, confirmations) = parse_review_block(&block, ordinal, &section.role)?;
    let finding_ids: Vec<&str> = findings.iter().map(|item| item.id.as_str()).collect();
    if finding_ids.iter().collect::<BTreeSet<_>>().len() != finding_ids.len() {
        return Err(malformed(format!("reviewer ordinal={ordinal} finding ID 중복")).into());
    }
    let confirmation_ids: BTreeSet<&str> = confirmations.iter().map(|item| item.id.as_str()).collect();
    if confirmation_ids.len() != confirmations.len() {
        return Err(malformed(format!("reviewer ordinal={ordinal} confirmation ID 중복")).into());
    }
    let (existing_block, existing_rows) = disposition_rows_for_ordinal(ticket_text, ordinal, &section.role)?;
    let existing_by_id: Vec<(&str, &Vec<(String, JValue)>)> =
        existing_rows.iter().map(|(parsed, raw)| (parsed.id.as_str(), raw)).collect();
    let extra: Vec<&str> = {
        let mut extra: Vec<&str> =
            existing_by_id.iter().map(|(id, _)| *id).filter(|id| !finding_ids.contains(id)).collect();
        extra.sort();
        extra.dedup();
        extra
    };
    if !extra.is_empty() {
        return Err(malformed(format!("reviewer ordinal={ordinal} extra disposition ID: {}", py_repr_str_list(&extra))).into());
    }
    let finding_zero_judged = existing_block.as_ref().is_some_and(|block| block.has(FINDING_ZERO_KEY));
    if !finding_ids.is_empty() && finding_zero_judged {
        return Err(malformed("finding이 있는 reviewer에 finding_zero disposition").into());
    }
    let redeclared = collect_review_finding_declarations(&section.role, rounds, Some(ordinal))?;
    let refused: Vec<String> = finding_ids
        .iter()
        .filter(|id| redeclared.contains(**id) || confirmation_ids.contains(**id))
        .map(|id| {
            let why = if redeclared.contains(*id) { "티켓 전역 재선언" } else { "같은 라운드 자기-확인" };
            format!("{id}({why})")
        })
        .collect();
    if !refused.is_empty() {
        return Err(malformed(format!(
            "reviewer {} ordinal={ordinal}에 판정 범위가 받지 않는 finding ID 가 있어 판정 빈 양식을 내지 않습니다: {} — 기존 finding 은 `confirmations` 로만 참조하고 `findings` 에는 신규 ID 만 씁니다",
            section.role,
            refused.join(", ")
        ))
        .into());
    }
    let head = || {
        vec![
            pair("version", FormJson::Int(PM_REVIEW_DISPOSITION_VERSION)),
            pair(PM_REVIEW_DISPOSITION_ROLE_KEY, s(&section.role)),
            pair("reviewer_ordinal", ordinal_value(ordinal)),
        ]
    };
    let payload = if finding_ids.is_empty() {
        if !confirmation_ids.is_empty() {
            return Err(delegate(format!(
                "reviewer {} ordinal={ordinal}은 confirmation-only 라운드라 PM이 판정할 신규 finding이 없습니다",
                section.role
            )));
        }
        if finding_zero_judged {
            return Err(pending(format!("reviewer ordinal={ordinal}은 이미 finding-zero 판정됨")).into());
        }
        if existing_block.is_some() {
            return Err(malformed(format!(
                "reviewer {} ordinal={ordinal}은 지적 0건 라운드인데 명세의 판정 블록이 목록 꼴(`dispositions`)이라 판정으로 인정되지 않습니다. 그 블록을 지운 뒤 이 명령을 다시 실행해 `finding_zero` 판정 블록을 넣으세요",
                section.role
            ))
            .into());
        }
        let mut values = head();
        values.push(pair(FINDING_ZERO_KEY, s(FINDING_ZERO_ACCEPTED)));
        form_object(&PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS, &values)
    } else {
        if finding_ids.iter().all(|id| existing_by_id.iter().any(|(existing, _)| existing == id)) {
            return Err(pending(format!("reviewer ordinal={ordinal}의 미판정 finding이 없습니다")).into());
        }
        let rows: Vec<FormJson> = finding_ids
            .iter()
            .map(|id| {
                let values: Vec<(String, FormJson)> = match existing_by_id.iter().find(|(existing, _)| existing == id) {
                    Some((_, raw)) => raw.iter().map(|(key, value)| (key.clone(), form_value(value))).collect(),
                    None => vec![pair("id", s(id)), pair("decision", s(DECISION_PLACEHOLDER))],
                };
                form_object(&PM_REVIEW_DISPOSITION_KEYS, &values)
            })
            .collect();
        let mut values = head();
        values.push(pair("dispositions", FormJson::Arr(rows)));
        form_object(&PM_REVIEW_DISPOSITION_PAYLOAD_KEYS, &values)
    };
    Ok(format!("```{PM_REVIEW_DISPOSITION_BLOCK}\n{}\n```\n", render_json(&payload)))
}

/// 이 리뷰 라운드에 PM 이 판정하지 않은 지적이 있는가. 지적이 없는 라운드는 거짓이다. 읽을 수 없으면 까닭 글이다.
pub fn has_undecided_findings(ticket_text: &str, rounds: &[Round], review: &Round) -> Result<bool, String> {
    match render_pm_review_disposition_template(ticket_text, rounds, Some(review.ordinal), Some(&review.role)) {
        Ok(form) => Ok(!form.contains(FINDING_ZERO_KEY)),
        // 모두 판정했거나, 앞 지적의 확인만 한 라운드다.
        Err(ContractError::Review(ReviewError { code: ReviewErrorCode::Pending, .. }) | ContractError::Delegate(_)) => Ok(false),
        Err(error) => Err(error.message().to_string()),
    }
}

// ── 수락 목록 글 ─────────────────────────────────────────────────────────

/// `render_pm_review_accepted(ticket, review_accepted)` — developer 프롬프트에 붙이는 수락한 지적 글. 0건이면 빈 글.
pub fn render_pm_review_accepted(ticket: &str, accepted: &ReviewAccepted) -> String {
    if accepted.accepted.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = vec![format!("## PM 이 수락한 리뷰 지적 — {ticket}"), String::new()];
    for (finding, disposition) in &accepted.accepted {
        let severity =
            if finding.severity.is_empty() { crate::review::PM_REVIEW_SEVERITY_UNSPECIFIED_LABEL } else { finding.severity.as_str() };
        lines.extend([
            format!("### {}", finding.id),
            format!("- 채널: {}", finding.reviewer_role),
            format!("- 심각도: {severity}"),
            format!("- 분류: {}", finding.classification),
            format!("- 권위 근거: {}", finding.authority),
            format!("- 관측 증거: {}", finding.evidence),
            format!("- reviewer 권고: {}", finding.recommendation),
            format!("- 설계 변경 여부: {}", finding.design_change),
            format!("- PM 판정 근거: {}", disposition.reason),
            format!("- 허용 수정 범위: {}", disposition.scope),
        ]);
        if !disposition.prerequisite.is_empty() {
            lines.push(format!("- 선행 권위: {}", disposition.prerequisite));
        }
        lines.push(String::new());
    }
    format!("{}\n\n{}", py_rstrip(&lines.join("\n")), pm_review_fix_scope_notice())
}

/// `PM_REVIEW_FIX_SCOPE_NOTICE` — fix 라운드 수락한 지적 꼬리의 수정 범위 제약 문단(끝 줄바꿈 포함). 기계 선언 값은 review 상수로
/// 채운다.
pub fn pm_review_fix_scope_notice() -> String {
    format!(
        "## 수정 범위 제약 (위 수락한 지적 공통)

- 위에 나열한 finding ID 와 각 `허용 수정 범위` 안에서만 고친다. 그 밖의 코드·테스트·문서는
  더 나은 방법이 보여도 이번 라운드에서 건드리지 않는다.
- 수정 방법이나 명세에 빈틈이 있으면 스스로 메우지 않는다. 수정 방법대로 따르면 다른 결함이 생기는
  상호작용도 빈틈이다. 구현을 멈추고 아래 형식으로 라운드 파일에 적은 뒤 종료한다.
  수정 방법을 보강해야 하면 현재 티켓을 멈추고 사용자에게 보고한다.
- 빈틈 보고로 끝난 라운드는 정상 산출이고 성공 종료다. 빈 손으로 끝내지 않으려고
  수정 방법 밖 구현을 얹지 않는다.
- `허용 수정 범위`가 `{PM_REVIEW_PM_OWNED_SCOPE_PREFIX}`로 시작하는 finding은 PM 소유다.
  developer는 구현하지 않고 해당 verify 행을 machine_verifiable=false ·
  reason={PM_REVIEW_VERIFY_PM_OWNED_REASON} · expected=<PM 완료 기준 실값>으로 채운다. scope 표시와
  verify 선언 중 하나만 있으면 돌려받기가 거부된다.

빈틈 보고 형식:
- 대상: 어느 finding ID 의 어느 수정 방법인가
- 빈틈: 수정 방법이 정하지 않은 지점은 무엇인가
- 충돌: 수정 방법대로 하면 무엇이 깨지는가 (재현 커맨드·파일:라인·관측값)
- 대안: 검토한 선택지와 각각의 영향 (권고까지만 쓰고 적용하지 않는다)
- 기계 선언: 그 ID 의 {PM_REVIEW_VERIFY_BLOCK} 행을 **지우지 말고** machine_verifiable=false ·
  reason={PM_REVIEW_VERIFY_GAP_REASON} 로 채운다(expected 에 빈틈 요지 한 줄). 이 행이 없으면
  엔진은 빈틈 보고와 태만을 구별하지 못해 PM 의 기계 확인이 통째로 막힌다.
"
    )
}

// ── verify 빈 양식 글과 기계 확인 절 ───────────────────────────────────────

/// source round 별로 묶는다(라운드 오름차순, 같은 라운드 안은 나온 차례).
fn group_by_round<'a, T>(rows: impl Iterator<Item = (u64, &'a T)>) -> BTreeMap<u64, Vec<&'a T>> {
    let mut grouped: BTreeMap<u64, Vec<&T>> = BTreeMap::new();
    for (source_round, row) in rows {
        grouped.entry(source_round).or_default().push(row);
    }
    grouped
}

fn fenced_json(kind: &str, payload: &FormJson) -> String {
    format!("```{kind}\n{}\n```\n", render_json(payload))
}

fn confirmation_payload(source_round: u64, rows: Vec<FormJson>) -> FormJson {
    form_object(
        &PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS,
        &[
            pair("version", FormJson::Int(PM_REVIEW_MACHINE_CONFIRMATION_VERSION)),
            pair("round", ordinal_value(source_round)),
            pair("confirmations", FormJson::Arr(rows)),
        ],
    )
}

fn confirmation_row(id: &str, status: &str, command: &str, observed: &str) -> FormJson {
    form_object(
        &PM_REVIEW_MACHINE_CONFIRMATION_ROW_KEYS,
        &[pair("id", s(id)), pair("status", s(status)), pair("command", s(command)), pair("observed", s(observed))],
    )
}

/// `render_pm_review_verify_template(template)` — 기계 확인 대상 행의 PM 확인 빈 양식(source round 오름차순 블록). 대상이
/// 없으면 빈 글.
pub fn render_pm_review_verify_template(template: &VerifyTemplate) -> String {
    if template.machine_rows.is_empty() {
        return String::new();
    }
    let status_placeholder = format!("<{}>", PM_REVIEW_CONFIRMATION_STATES.join("|"));
    let grouped = group_by_round(template.machine_rows.iter().map(|(source_round, row)| (*source_round, row)));
    let blocks: Vec<String> = grouped
        .into_iter()
        .map(|(source_round, rows)| {
            let mut lines = vec![format!("## 기계 확인 대상 — developer round {source_round}"), String::new()];
            for row in &rows {
                lines.push(format!("- {}: `{}` → expected: {}", row.id, row.command, row.expected));
            }
            lines.push(String::new());
            let confirmations =
                rows.iter().map(|row| confirmation_row(&row.id, &status_placeholder, &row.command, OBSERVED_PLACEHOLDER)).collect();
            let fenced = fenced_json(PM_REVIEW_CONFIRMATION_BLOCK, &confirmation_payload(source_round, confirmations));
            lines.push(fenced.trim_end_matches('\n').to_string());
            format!("{}\n", lines.join("\n"))
        })
        .collect();
    blocks.join("\n")
}

/// `_pm_review_observed_excerpt(text, expected)` — 관측값 발췌. 2,000글자(코드 포인트) 이하는 그대로, 넘으면 기대값 자리를 담은
/// 창이고 기대값이 없으면 끝 2,000글자다.
pub fn pm_review_observed_excerpt(text: &str, expected: &str) -> String {
    let limit = PM_REVIEW_CONFIRMATION_OBSERVED_LIMIT;
    let boundaries: Vec<usize> = text.char_indices().map(|(index, _)| index).chain(std::iter::once(text.len())).collect();
    let length = boundaries.len() - 1;
    if length <= limit {
        return text.to_string();
    }
    // 글자 자리를 바이트 자리로 — 경계 목록이 길이 + 1 칸이라 0..=length 자리는 모두 있다.
    let byte_at = |char_index: usize| boundaries[char_index.min(length)];
    let Some((match_start, match_end)) = expected_match(expected, text) else {
        return format!("{PM_REVIEW_OBSERVED_ELLIPSIS}{}", &text[byte_at(length - limit)..]);
    };
    let end = length.min(match_end.max(match_start + limit));
    let start = end.saturating_sub(limit);
    let prefix = if start > 0 { PM_REVIEW_OBSERVED_ELLIPSIS } else { "" };
    let suffix = if end < length { PM_REVIEW_OBSERVED_ELLIPSIS } else { "" };
    format!("{prefix}{}{suffix}", &text[byte_at(start)..byte_at(end)])
}

/// `_render_pm_review_confirmation_block` — 한 developer round 의 확인 블록.
fn render_confirmation_block(source_round: u64, rows: &[&MachineConfirmation]) -> String {
    let rows = rows.iter().map(|row| confirmation_row(&row.id, &row.status, &row.command, &row.observed)).collect();
    fenced_json(PM_REVIEW_CONFIRMATION_BLOCK, &confirmation_payload(source_round, rows))
}

/// `render_pm_review_confirmation_section(rows)` — 실행 결과를 명세 PM 영역에 붙일 절(source round 오름차순). 없으면 빈 글.
pub fn render_pm_review_confirmation_section(rows: &[(u64, MachineConfirmation)]) -> String {
    let grouped = group_by_round(rows.iter().map(|(source_round, row)| (*source_round, row)));
    grouped
        .into_iter()
        .map(|(source_round, rows)| {
            format!(
                "{PM_REVIEW_CONFIRMATION_SECTION} (developer round {source_round})\n\n{}",
                render_confirmation_block(source_round, &rows)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 합칠 수 있게 읽은 확인 블록 하나(블록, source round, 행).
type MergeBlock = (Block, u64, Vec<MachineConfirmation>);

/// 확인 블록의 `round` — 1 이상 정수. u64 를 넘는 값은 Python 에서도 합친 뒤 판정 범위 판독이 developer 라운드가 아니라고
/// 거부하므로 그 글로 거부한다(설계 밖 다른 동작 D10).
fn merge_round(block: &Block) -> Result<u64, ReviewError> {
    match block.get("round") {
        Some(JValue::Int(number)) if *number >= 1 => u64::try_from(*number)
            .map_err(|_| malformed(format!("{PM_REVIEW_CONFIRMATION_BLOCK} round={number}는 developer 라운드가 아닙니다"))),
        Some(JValue::BigInt(digits)) if !digits.starts_with('-') => {
            Err(malformed(format!("{PM_REVIEW_CONFIRMATION_BLOCK} round={digits}는 developer 라운드가 아닙니다")))
        }
        _ => Err(malformed("confirmation.round은 1 이상 정수여야 합니다")),
    }
}

/// `_pm_review_confirmation_blocks_for_merge(text, confirmation_only)` — 확인 블록을 엄격한 행으로 읽는다.
fn confirmation_blocks_for_merge(text: &str, confirmation_only: bool) -> Result<Vec<MergeBlock>, ReviewError> {
    let mut parsed: Vec<MergeBlock> = Vec::new();
    for block in json_blocks(text)? {
        if block.kind != PM_REVIEW_CONFIRMATION_BLOCK {
            if confirmation_only {
                return Err(malformed(format!("confirmation append 입력에 다른 review block이 있습니다: {}", block.kind)));
            }
            continue;
        }
        exact_keys(&block.value, &PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS, PM_REVIEW_CONFIRMATION_BLOCK)?;
        version(&block.value, PM_REVIEW_CONFIRMATION_BLOCK, &[PM_REVIEW_MACHINE_CONFIRMATION_VERSION])?;
        let source_round = merge_round(&block)?;
        let Some(JValue::Arr(raw_rows)) = block.get("confirmations") else {
            return Err(malformed("confirmations는 JSON array여야 합니다"));
        };
        let rows = raw_rows.iter().map(|raw| parse_machine_confirmation_row(raw, source_round)).collect::<Result<Vec<_>, _>>()?;
        let ids: BTreeSet<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        if ids.len() != rows.len() {
            return Err(malformed(format!("{PM_REVIEW_CONFIRMATION_BLOCK} round={source_round} ID 중복")));
        }
        parsed.push((block, source_round, rows));
    }
    if confirmation_only && parsed.is_empty() {
        return Err(malformed("append할 confirmation block이 없습니다"));
    }
    Ok(parsed)
}

fn round_list(rounds: &[u64]) -> String {
    format!("[{}]", rounds.iter().map(u64::to_string).collect::<Vec<_>>().join(", "))
}

/// `_merge_pm_review_confirmation_section(body, section, rounds)` — 같은 developer round 블록에는 빠진 PM 몫 terminal 행만
/// 합치고, 새 round 는 끝에 붙인다. 합친 명세를 판정 범위 판독이 받아야 한다. (합친 글, 바뀌었는가).
pub fn merge_pm_review_confirmation_section(body: &str, section: &str, rounds: &[Round]) -> Result<(String, bool), ReviewError> {
    let existing = confirmation_blocks_for_merge(body, false)?;
    let incoming = confirmation_blocks_for_merge(section, true)?;
    let existing_rounds: Vec<u64> = existing.iter().map(|(_, source_round, _)| *source_round).collect();
    let incoming_rounds: Vec<u64> = incoming.iter().map(|(_, source_round, _)| *source_round).collect();
    if existing_rounds.iter().collect::<BTreeSet<_>>().len() != existing_rounds.len() {
        return Err(malformed(format!("기존 confirmation round 중복: {}", round_list(&existing_rounds))));
    }
    if incoming_rounds.iter().collect::<BTreeSet<_>>().len() != incoming_rounds.len() {
        return Err(malformed(format!("append confirmation round 중복: {}", round_list(&incoming_rounds))));
    }
    let mut replacements: Vec<(usize, usize, String)> = Vec::new();
    let mut additions: Vec<(u64, MachineConfirmation)> = Vec::new();
    let mut changed = false;
    for (_, source_round, rows) in incoming {
        let Some((block, _, existing_rows)) = existing.iter().find(|(_, existing_round, _)| *existing_round == source_round) else {
            additions.extend(rows.into_iter().map(|row| (source_round, row)));
            changed = true;
            continue;
        };
        let mut merged: Vec<MachineConfirmation> = existing_rows.clone();
        let mut round_changed = false;
        for row in rows {
            if let Some(present) = merged.iter().find(|present| present.id == row.id) {
                if *present != row {
                    return Err(malformed(format!("confirmation round={source_round} id={} 기존 행과 충돌합니다", row.id)));
                }
                continue;
            }
            if !(row.status == PM_REVIEW_CONFIRMATION_RESOLVED && row.command == PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND) {
                return Err(malformed(format!(
                    "confirmation round={source_round} 기존 block에는 빠진 strict PM-owned terminal 행만 병합할 수 있습니다: {}",
                    row.id
                )));
            }
            merged.push(row);
            round_changed = true;
        }
        if round_changed {
            let merged_refs: Vec<&MachineConfirmation> = merged.iter().collect();
            replacements.push((block.start, block.end, render_confirmation_block(source_round, &merged_refs)));
            changed = true;
        }
    }
    let mut merged_body = body.to_string();
    replacements.sort_by_key(|replacement| std::cmp::Reverse(replacement.0));
    for (start, end, replacement) in replacements {
        merged_body.replace_range(start..end, &replacement);
    }
    if !additions.is_empty() {
        merged_body = format!("{}\n\n{}", merged_body.trim_end_matches('\n'), render_pm_review_confirmation_section(&additions));
    }
    parse_pm_review_accepted(&merged_body, rounds)?;
    Ok((merged_body, changed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::{Disposition, Finding, ADDITIONAL_REVIEWER_ROLE};

    const REVIEW_ROUND_HEAD: &str = "## 리뷰 (code-reviewer · 2026-01-02)\n\n## 판정\n판정: 반려\n\n";

    fn round(role: &str, ordinal: u64, text: &str) -> Round {
        Round { ordinal, role: role.into(), file_name: format!("{ordinal:02}-{role}.md"), text: text.into(), pending: false }
    }

    /// 판 3 finding 하나를 담은 code-reviewer 라운드 글.
    fn review_round_text(finding_id: &str) -> String {
        format!(
            "{REVIEW_ROUND_HEAD}```pm-review-v1\n{{\"version\":3,\"findings\":[{{\"id\":\"{finding_id}\",\"class\":\"implementation-defect\",\"severity\":\"must-fix\",\"authority\":\"설계\",\"evidence\":\"e\",\"recommendation\":\"r\",\"fix_contract\":{{\"location\":\"src/a.py:1\",\"failure\":\"f\",\"design\":\"d\",\"test\":\"tests/test_a.py\",\"command\":\"make check\",\"expected\":\"ok\"}},\"design_change\":false}}],\"confirmations\":[]}}\n```\n"
        )
    }

    fn target(path: &str, in_tree: bool) -> ContractTarget {
        ContractTarget { path: path.into(), in_tree }
    }

    fn reviewer_target(value: &str, required: bool) -> Result<Option<ContractTarget>, DelegateError> {
        contract_target(value, "reviewer F-001.test", required)
    }

    fn architect_contract(payload: &str) -> String {
        format!("```{ARCHITECT_TEST_BLOCK}\n{payload}\n```\n")
    }

    fn architect_row(target: &str, command: &str) -> String {
        format!(
            "{{\"version\":1,\"tests\":[{{\"id\":\"AT-001\",\"target\":{},\"command\":{},\"expected\":\"1 passed\",\"negative\":\"음성\"}}]}}",
            pm_pycompat::pyjson::dumps_str(target),
            pm_pycompat::pyjson::dumps_str(command)
        )
    }

    fn delegate_message(result: Result<Option<Vec<ArchitectTest>>, ContractError>) -> String {
        match result {
            Err(ContractError::Delegate(error)) => error.message().to_string(),
            other => panic!("위임 오류가 아님: {other:?}"),
        }
    }

    fn accepted(ids: &[&str]) -> ReviewAccepted {
        let pairs = ids
            .iter()
            .map(|id| {
                let finding = Finding {
                    id: id.to_string(),
                    classification: "implementation-defect".into(),
                    authority: "설계".into(),
                    evidence: "e".into(),
                    recommendation: "r".into(),
                    design_change: false,
                    reviewer_ordinal: 1,
                    severity: "must-fix".into(),
                    reviewer_role: INTERNAL_REVIEW_ROLE.into(),
                    fix_contract: None,
                };
                let disposition = Disposition {
                    id: id.to_string(),
                    decision: "accepted".into(),
                    reason: "수락".into(),
                    scope: "고친다".into(),
                    prerequisite: String::new(),
                    reviewer_ordinal: 1,
                    reviewer_role: INTERNAL_REVIEW_ROLE.into(),
                };
                (finding, disposition)
            })
            .collect();
        ReviewAccepted { accepted: pairs, confirmation_cursor: Vec::new() }
    }

    /// `test_observed_excerpt_keeps_the_expected_value_visible`.
    #[test]
    fn observed_excerpt_keeps_the_expected_value_visible() {
        let limit = PM_REVIEW_CONFIRMATION_OBSERVED_LIMIT;
        let noisy = format!("{}찾는값{}", "x".repeat(limit), "y".repeat(limit));
        let excerpt = pm_review_observed_excerpt(&noisy, "찾는값");
        assert!(excerpt.contains("찾는값") && excerpt.chars().count() <= limit + 2, "{}", excerpt.chars().count());
    }

    /// `test_t1086_observed_excerpt_keeps_a_count_drift_match_visible`.
    #[test]
    fn t1086_observed_excerpt_keeps_a_count_drift_match_visible() {
        let limit = PM_REVIEW_CONFIRMATION_OBSERVED_LIMIT;
        let noisy = format!("{} 12 passed {}", "x".repeat(limit), "y".repeat(limit));
        let excerpt = pm_review_observed_excerpt(&noisy, "3 passed");
        assert!(excerpt.contains("12 passed") && excerpt.chars().count() <= limit + 2);
    }

    /// `test_notice_attaches_once_at_tail_for_accepted_findings`.
    #[test]
    fn notice_attaches_once_at_tail_for_accepted_findings() {
        let rendered = render_pm_review_accepted("T-TEST", &accepted(&["F-001"]));
        let notice = pm_review_fix_scope_notice();
        assert!(rendered.starts_with("## PM 이 수락한 리뷰 지적 — T-TEST"));
        assert_eq!(rendered.matches(&notice).count(), 1);
        assert!(py_rstrip(&rendered).ends_with(py_rstrip(&notice)));
        assert!(rendered.find("### F-001") < rendered.find(&notice));
    }

    /// `test_notice_attaches_once_regardless_of_finding_count`.
    #[test]
    fn notice_attaches_once_regardless_of_finding_count() {
        let rendered = render_pm_review_accepted("T-TEST", &accepted(&["F-001", "F-002"]));
        assert!(rendered.contains("F-001") && rendered.contains("F-002"));
        assert_eq!(rendered.matches(&pm_review_fix_scope_notice()).count(), 1);
    }

    /// `test_empty_accepted_findings_stay_empty`(Rust 수락 목록에는 finding_zero 칸이 없어 두 사례가 하나).
    #[test]
    fn empty_accepted_findings_stay_empty() {
        assert_eq!(render_pm_review_accepted("T-TEST", &accepted(&[])), "");
    }

    /// `test_t0658_review_contract_tracks_parser_token_sources_without_literal_copy`(바꿔 옮김) — 토큰 바꿔 끼우기 대신 파서 허용
    /// 토큰 전부가 머리말에 선언형으로 있고 0건 항목 토큰도 모두 있는지.
    #[test]
    fn t0658_preamble_carries_every_parser_token() {
        let preamble = internal_review_format_preamble();
        for token in PASS_VERDICT_TOKENS.iter().chain(&REJECT_VERDICT_TOKENS) {
            assert!(preamble.contains(&format!("`판정: {token}`")), "{token}");
        }
        for token in NONE_ITEM_TOKENS {
            assert!(preamble.contains(&format!("`- {token}`")), "{token}");
        }
        assert!(preamble.starts_with("내부 리뷰 산출 형식(판정 파서 계약):\n- 판정 선언은 행 선두에 `판정: 통과` 또는 `판정: 반려`로"));
    }

    /// `test_t1086_existing_marker_is_an_architect_target_through_the_shared_rule`.
    #[test]
    fn t1086_existing_marker_is_an_architect_target_through_the_shared_rule() {
        let field = "architect test AT-001.target";
        assert_eq!(
            contract_test_requirement("existing: tests/test_existing.py", field, true).unwrap(),
            ContractTestRequirement::Existing(target("tests/test_existing.py", true))
        );
        assert!(contract_target("existing: tests/test_existing.py", field, true).is_err());
    }

    /// `test_contract_target_binds_only_the_first_token`.
    #[test]
    fn contract_target_binds_only_the_first_token() {
        let first = "tests/test_pm_review_accepted.py에 첫 토큰 회귀를 추가한다. tests/test_round_budget.py 는 이번 라운드가 손대지 않는다.";
        assert_eq!(reviewer_target(first, false).unwrap(), Some(target("tests/test_pm_review_accepted.py", true)));
        assert_eq!(
            reviewer_target("tests/test_a.py와 tests/test_b.py과 tests/test_c.py, tests/test_d.py.", false).unwrap(),
            Some(target("tests/test_a.py", true))
        );
        assert_eq!(reviewer_target("tests/test_a.py::test_case 로 좁힌 대상", false).unwrap(), Some(target("tests/test_a.py", true)));
        let prose_first = "회귀는 tests/test_a.py 에 추가한다";
        assert_eq!(reviewer_target(prose_first, false).unwrap(), None);
        assert!(reviewer_target(prose_first, true).unwrap_err().message().contains("첫 토큰이 경로가 아닙니다"));
    }

    /// `test_contract_target_table`(11 사례).
    #[test]
    fn contract_target_table() {
        let cases = [
            ("tests/test_x.py", "tests/test_x.py", true),
            ("tests/test_x.py::test_a 케이스", "tests/test_x.py", true),
            ("tests/test_x.py에 추가", "tests/test_x.py", true),
            ("src/a.c", "src/a.c", true),
            ("scripts/hil.sh 장비 시험", "scripts/hil.sh", true),
            ("manager/ui/src/__tests__/App.test.tsx", "manager/ui/src/__tests__/App.test.tsx", true),
            ("./Makefile", "Makefile", true),
            ("tests/../test_escape.py에 회귀를 추가한다", "test_escape.py", true),
            ("/opt/hil/run.sh", "/opt/hil/run.sh", false),
            ("C:\\hil\\run.ps1", "C:\\hil\\run.ps1", false),
            ("../hil/run.sh", "../hil/run.sh", false),
        ];
        for (value, path, in_tree) in cases {
            let want = Some(target(path, in_tree));
            assert_eq!(reviewer_target(value, false).unwrap(), want, "{value}");
            assert_eq!(reviewer_target(value, true).unwrap(), want, "{value}");
        }
    }

    /// `test_contract_target_without_a_separator_is_not_a_path`(3 사례).
    #[test]
    fn contract_target_without_a_separator_is_not_a_path() {
        for value in ["추가 회귀", "Makefile", "tests/test_joined.py임의문자를 허용하지 않는다"] {
            assert_eq!(reviewer_target(value, false).unwrap(), None, "{value}");
            assert!(reviewer_target(value, true).unwrap_err().message().contains("첫 토큰이 경로가 아닙니다"), "{value}");
        }
    }

    /// `test_contract_test_requirement_kinds`(4 사례).
    #[test]
    fn contract_test_requirement_kinds() {
        let field = "reviewer F-001.test";
        let cases = [
            ("existing: tests/test_a.py 기존 1건", ContractTestRequirement::Existing(target("tests/test_a.py", true))),
            ("existing: /opt/hil/run.sh 장비", ContractTestRequirement::Existing(target("/opt/hil/run.sh", false))),
            ("src/a.c 경계 회귀", ContractTestRequirement::Changed(target("src/a.c", true))),
            ("추가 회귀 1건", ContractTestRequirement::Location),
        ];
        for (value, want) in cases {
            assert_eq!(contract_test_requirement(value, field, false).unwrap(), want, "{value}");
        }
    }

    /// `test_architect_target_uses_the_same_first_token_rule`.
    #[test]
    fn architect_target_uses_the_same_first_token_rule() {
        let multi = "tests/test_pm_review_accepted.py::test_first (cwd=work/slot_1) · tests/test_round_budget.py 는 대상이 아니다";
        assert_eq!(
            contract_target(multi, "architect 필수 테스트 AT-001.target", true).unwrap(),
            Some(target("tests/test_pm_review_accepted.py", true))
        );
        let command = "python3 -m pytest tests/test_pm_review_accepted.py -q";
        let parsed = parse_architect_tests(&architect_contract(&architect_row(multi, command))).unwrap().unwrap();
        assert_eq!(parsed[0].target, multi);
        for value in ["src/a.c", "scripts/hil.sh", "./Makefile", "/opt/hil/run.sh"] {
            let parsed = parse_architect_tests(&architect_contract(&architect_row(value, command))).unwrap().unwrap();
            assert_eq!(parsed[0].target, value);
        }
        let refused = parse_architect_tests(&architect_contract(&architect_row("회귀는 tests/test_a.py 에 추가한다", command)));
        assert!(delegate_message(refused).contains("첫 토큰이 경로가 아닙니다"));
    }

    /// 계약 행의 칸 하나를 엔진 빈 양식 글 그대로 두면 그 칸 이름을 실은 위임 거절이고, 빈 양식 글과 다른 글은 꺾쇠 낱말이 있어도
    /// 값이다(F-002, R4-08 결정 절 PM 판단).
    #[test]
    fn architect_contract_refuses_a_field_left_at_the_skeleton_text() {
        let real = [("target", "tests/test_round_budget.py"), ("command", "python3 --version"), ("expected", "Python"), ("negative", "계약 누락을 거부")];
        let row = |values: &[(&str, &str)]| {
            let cells: Vec<String> = values.iter().map(|(key, value)| format!("\"{key}\":{}", pm_pycompat::pyjson::dumps_str(value))).collect();
            format!("{{\"version\":1,\"tests\":[{{\"id\":\"AT-001\",{}}}]}}", cells.join(","))
        };
        for (key, skeleton) in ARCHITECT_TEST_SKELETON_FIELDS {
            let values: Vec<(&str, &str)> = real.iter().map(|(name, value)| (*name, if *name == key { skeleton } else { value })).collect();
            let message = delegate_message(parse_architect_tests(&architect_contract(&row(&values))));
            assert_eq!(message, format!("architect test.{key}를 placeholder가 아닌 실값으로 채워야 합니다"), "{key}");
        }
        let values: Vec<(&str, &str)> = real.iter().map(|(name, value)| (*name, if *name == "negative" { "<worktree> 가 없으면 실패" } else { value })).collect();
        let tests = parse_architect_tests(&architect_contract(&row(&values))).unwrap().unwrap();
        assert_eq!(tests[0].negative, "<worktree> 가 없으면 실패");
        assert!(render_architect_test_skeleton().contains(ARCHITECT_TEST_SKELETON_FIELDS[2].1));
        assert_eq!(parse_architect_tests(&render_architect_test_skeleton()).unwrap(), None);
    }

    /// `test_architect_test_target_still_requires_a_path` — reviewer 추가 회귀의 완화(경로 아닌 산문은 대상 없음)가 architect 대상까지
    /// 풀지 않는다.
    #[test]
    fn architect_test_target_still_requires_a_path() {
        let prose = "회귀 시험을 하나 더한다";
        assert!(contract_target(prose, "architect 필수 테스트 AT-001.target", true).unwrap_err().message().contains("첫 토큰이 경로가 아닙니다"));
        assert_eq!(contract_target(prose, "reviewer 추가 회귀 F-001.test", false).unwrap(), None);
        let refused = parse_architect_tests(&architect_contract(&architect_row(prose, "python3 --version")));
        assert!(delegate_message(refused).contains("첫 토큰이 경로가 아닙니다"));
    }

    /// `test_t1086_architect_contract_accepts_existing_targets`.
    #[test]
    fn t1086_architect_contract_accepts_existing_targets() {
        let command = "python3 -m pytest tests/test_a.py -q";
        let existing = "existing: tests/test_a.py";
        assert_eq!(parse_architect_tests(&architect_contract(&architect_row(existing, command))).unwrap().unwrap()[0].target, existing);
        for value in ["existing:", "existing:tests/test_a.py", "existing: 산문"] {
            delegate_message(parse_architect_tests(&architect_contract(&architect_row(value, command))));
        }
    }

    /// `test_architect_contract_accepts_empty_tests_with_a_concrete_reason`.
    #[test]
    fn architect_contract_accepts_empty_tests_with_a_concrete_reason() {
        let text = architect_contract("{\"version\":1,\"tests\":[],\"no_tests_reason\":\"문서만 바뀌어 붙일 시험이 없다\"}");
        assert_eq!(parse_architect_tests(&text).unwrap(), Some(Vec::new()));
    }

    /// `test_architect_contract_refuses_empty_tests_without_a_concrete_reason`(4 사례).
    #[test]
    fn architect_contract_refuses_empty_tests_without_a_concrete_reason() {
        let cases = [
            (Some(""), "비어 있지 않은 문자열"),
            (None, "필수 테스트가 1건 이상 필요합니다. 붙일 시험이 없으면"),
        ];
        for (reason, message) in cases {
            let payload = match reason {
                Some(reason) => format!("{{\"version\":1,\"tests\":[],\"no_tests_reason\":{}}}", pm_pycompat::pyjson::dumps_str(reason)),
                None => "{\"version\":1,\"tests\":[]}".to_string(),
            };
            assert!(delegate_message(parse_architect_tests(&architect_contract(&payload))).contains(message), "{reason:?}");
        }
    }

    /// `test_architect_contract_refuses_a_reason_next_to_tests`.
    #[test]
    fn architect_contract_refuses_a_reason_next_to_tests() {
        let payload = "{\"version\":1,\"tests\":[{\"id\":\"AT-001\",\"target\":\"tests/test_round_budget.py\",\"command\":\"python3 --version\",\"expected\":\"Python\",\"negative\":\"계약 누락을 거부\"}],\"no_tests_reason\":\"시험이 있는데 사유도 적음\"}";
        assert!(delegate_message(parse_architect_tests(&architect_contract(payload)))
            .contains("필수 테스트가 있으면 no_tests_reason 를 쓸 수 없습니다"));
    }

    /// `test_an_untouched_contract_skeleton_is_no_contract`.
    #[test]
    fn an_untouched_contract_skeleton_is_no_contract() {
        let body = "## 경계 실측\n- 고정 수열\n\n## 테스트 전략\n- 정상·실패\n\n";
        assert_eq!(parse_architect_tests(&format!("{body}{}\n검토 판정: 설계 통과\n", render_architect_test_skeleton())).unwrap(), None);
        assert_eq!(parse_architect_tests(&format!("{body}검토 판정: 설계 통과\n")).unwrap(), None);
        // 빈 양식과 한 글자라도 다르면 계약으로 읽는다(꺾쇠 자리표시 글은 그 칸 규칙에서 걸린다).
        let edited = render_architect_test_skeleton().replace("\"AT-001\"", "\"AT-002\"");
        assert!(!delegate_message(parse_architect_tests(&edited)).is_empty());
    }

    /// 꺾쇠 낱말·자리표시 낱말이 든 글 칸은 값이다 — 빈 양식인지는 엔진이 깐 빈 양식과의 대조로만 본다(R4-08 PM 판단 2026-12-11,
    /// Python `test_architect_contract_rejects_placeholder_in_every_string_field` 의 규칙을 옮기지 않았다).
    #[test]
    fn architect_contract_takes_angle_bracket_words_as_values() {
        let payload = "{\"version\":1,\"tests\":[{\"id\":\"AT-001\",\"target\":\"tests/test_round_budget.py\",\"command\":\"python3 --version\",\"expected\":\"Python\",\"negative\":\"<worktree> 가 없으면 실패\"}]}";
        let tests = parse_architect_tests(&architect_contract(payload)).unwrap().unwrap();
        assert_eq!(tests[0].negative, "<worktree> 가 없으면 실패");
        let reason = "{\"version\":1,\"tests\":[],\"no_tests_reason\":\"<문서만 바꾼다>\"}";
        assert_eq!(parse_architect_tests(&architect_contract(reason)).unwrap(), Some(Vec::new()));
    }

    /// `test_disposition_template_defaults_latest_and_honors_explicit_ordinal`.
    #[test]
    fn disposition_template_defaults_latest_and_honors_explicit_ordinal() {
        let rounds = [round(INTERNAL_REVIEW_ROLE, 1, &review_round_text("F-001")), round(INTERNAL_REVIEW_ROLE, 2, &review_round_text("F-002"))];
        let latest = render_pm_review_disposition_template("", &rounds, None, None).unwrap();
        let first = render_pm_review_disposition_template("", &rounds, Some(1), None).unwrap();
        assert!(latest.contains("\"reviewer_ordinal\":2") && latest.contains("\"id\":\"F-002\""));
        assert!(first.contains("\"reviewer_ordinal\":1") && first.contains("\"id\":\"F-001\""));
    }

    /// `test_the_refused_marker_line_is_read_back_for_every_round_role`(표 9-4, 옛 상수 대신 `pm_review_refused_line`).
    #[test]
    fn the_refused_marker_line_is_read_back_for_every_round_role() {
        for (role, _) in crate::round_rules::ROLE_LABELS {
            let line = pm_review_refused_line(role);
            assert!(refused_marker_present(&line), "{role}");
            assert!(refused_marker_present(&format!("머리\n{line}\n꼬리\n")), "{role}");
        }
        assert_eq!(pm_review_refused_line(ADDITIONAL_REVIEWER_ROLE), "<!-- pm-review-refused role=additional-reviewer -->");
        assert!(!refused_marker_present("<!-- pm-review-refused -->\n<!-- pm-review-refused role= -->\n"));
    }

    /// D8: 블록 JSON 겹침이 상한을 넘으면 계약 함수는 사유 글·위임 오류로 접지 않고 엔진 오류(`RecursionError`)로 끝낸다.
    #[test]
    fn rvrules_json_depth_is_engine_error() {
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        let architect = architect_contract(&format!("{{\"version\":1,\"tests\":[],\"no_tests_reason\":{deep}}}"));
        match parse_architect_tests(&architect) {
            Err(ContractError::Engine(error)) => assert_eq!(error.kind, "깊이 초과"),
            other => panic!("엔진 오류가 아님: {other:?}"),
        }
        let reply = format!("```pm-review-v1\n{{\"version\":3,\"findings\":{deep},\"confirmations\":[]}}\n```\n");
        assert_eq!(validate_review_block(&reply, INTERNAL_REVIEW_ROLE).unwrap_err().kind, "깊이 초과");
        assert_eq!(review_collect_problem(&reply, "", &[], INTERNAL_REVIEW_ROLE).unwrap_err().kind, "깊이 초과");
        // 리뷰 오류에서 오는 깊이 초과(`From<ReviewError>`)도 Review 갈래가 아니라 엔진 오류다.
        let rounds = [round(INTERNAL_REVIEW_ROLE, 1, &format!("{REVIEW_ROUND_HEAD}{reply}"))];
        match render_pm_review_disposition_template("", &rounds, None, None) {
            Err(ContractError::Engine(error)) => assert_eq!(error.kind, "깊이 초과"),
            other => panic!("엔진 오류가 아님: {other:?}"),
        }
        // 깊이 128 까지는 읽어서 계약 거부 글이다.
        let readable = format!("{}{}", "[".repeat(126), "]".repeat(126));
        let shallow = architect_contract(&format!("{{\"version\":1,\"tests\":[],\"no_tests_reason\":{readable}}}"));
        assert!(delegate_message(parse_architect_tests(&shallow)).contains("비어 있지 않은 문자열"));
        // 엔진 오류로 옮길 때 갈래 이름이 남는다.
        assert_eq!(EngineError::from(ContractError::Delegate(DelegateError::new("x"))).kind, "DelegateError");
        assert_eq!(EngineError::from(ContractError::Review(malformed("x"))).kind, "PMReviewError");
    }
}
