//! 설계와 리뷰의 계약 문법 (Python `domain/review_contract.py`): 회신 블록 검증과 돌려받기 문제, 판정 빈 양식, 수락
//! 목록 글, verify 빈 양식 글, 관측 발췌, 기계 확인 절 그리기와 합치기.
//!
//! 파일·프로세스·시계를 건드리지 않는다. 블록 JSON 의 깊이 초과는 언제나 엔진 오류다(사유 글로 접지 않는다, 다른 동작 D8).

use crate::delegate_errors::DelegateError;
use crate::exit::EngineError;
use crate::review::{
    exact_keys, expected_match, json_blocks, malformed,
    parse_machine_confirmation_row, refused_marker_present, render_json, s, version, Block,
    FormJson, MachineConfirmation, ReviewError, ReviewErrorCode, PM_REVIEW_BLOCK, PM_REVIEW_CONFIRMATION_BLOCK,
    PM_REVIEW_CONFIRMATION_RESOLVED, PM_REVIEW_CONFIRMATION_STATES, PM_REVIEW_DISPOSITION_BLOCK, PM_REVIEW_DISPOSITION_KEYS,
    PM_REVIEW_DISPOSITION_PAYLOAD_KEYS, PM_REVIEW_DISPOSITION_ROLE_KEY, PM_REVIEW_DISPOSITION_VERSION, PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS,
    PM_REVIEW_MACHINE_CONFIRMATION_ROW_KEYS, PM_REVIEW_MACHINE_CONFIRMATION_VERSION, PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND,
    PM_REVIEW_PM_OWNED_SCOPE_PREFIX, PM_REVIEW_REFUSED_MARKER, PM_REVIEW_VERIFY_BLOCK, PM_REVIEW_VERIFY_GAP_REASON,
    PM_REVIEW_VERIFY_PM_OWNED_REASON, REVIEW_ROLES, INTERNAL_REVIEW_ROLE,
};
use crate::review_state::{
    block_for_round, collect_review_finding_declarations, collect_review_finding_ids, disposition_rows_for_ordinal,
    next_review_finding_id, parse_pm_review_accepted, parse_review_block, review_engine_error, surface_rounds, ReviewAccepted, VerifyTemplate,
};
use crate::round_rules::Round;
use pm_pycompat::pyfmt::{py_repr_str_list, py_rstrip};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::collections::{BTreeMap, BTreeSet};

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
/// 1.x 가 지적 0건 라운드에 적던 판정의 열쇠.
const FINDING_ZERO_KEY: &str = "finding_zero";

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

/// 회신의 리뷰 블록 검증 — 통과면 Ok(Ok(ID)), 위반이면 Ok(Err(사유)). 깊이 초과만 엔진 오류.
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
        let mut seen = rounds.to_vec();
        seen.push(Round { ordinal: 0, role: reviewer_role.to_string(), file_name: String::new(), text: reply_text.to_string(), pending: false });
        return Ok(Some(format!(
            "{} 는 다른 리뷰가 먼저 썼다. {} 부터 다시 매기고 같은 라운드로 낸다",
            collisions.into_iter().map(String::as_str).collect::<Vec<_>>().join(", "),
            next_review_finding_id(ticket_text, reviewer_role, &seen).map_err(review_engine_error)?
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
/// 마지막 판정 범위 라운드다. 새 지적이 없는 라운드는 거절한다.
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
    if finding_ids.is_empty() {
        return Err(ContractError::Delegate(DelegateError::new(format!("{} 의 리뷰 라운드 {ordinal:02} 에는 판정할 새 지적이 없다", section.role))));
    }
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
    let values = [
        pair("version", FormJson::Int(PM_REVIEW_DISPOSITION_VERSION)),
        pair(PM_REVIEW_DISPOSITION_ROLE_KEY, s(&section.role)),
        pair("reviewer_ordinal", ordinal_value(ordinal)),
        pair("dispositions", FormJson::Arr(rows)),
    ];
    let payload = form_object(&PM_REVIEW_DISPOSITION_PAYLOAD_KEYS, &values);
    Ok(format!("```{PM_REVIEW_DISPOSITION_BLOCK}\n{}\n```\n", render_json(&payload)))
}

/// 이 리뷰 라운드에 PM 이 판정하지 않은 지적이 있는가. 읽을 수 없으면 까닭 글이다.
pub fn has_undecided_findings(ticket_text: &str, review: &Round) -> Result<bool, String> {
    let undecided = || {
        let (findings, _) = parse_review_block(&block_for_round(review.ordinal, &review.text)?, review.ordinal, &review.role)?;
        let (_, decided) = disposition_rows_for_ordinal(ticket_text, review.ordinal, &review.role)?;
        Ok(findings.iter().any(|finding| !decided.iter().any(|(row, _)| row.id == finding.id)))
    };
    undecided().map_err(|error: ReviewError| error.message)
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
    use crate::review::{Disposition, Finding};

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
        ReviewAccepted { accepted: pairs, confirmation_cursor: Vec::new(), seen: vec![1; ids.len()] }
    }

    /// 새 지적마다 판정이 있는지 번호로 견준다. 모두 정했거나 새 지적이 없으면 남은 것이 없다.
    #[test]
    fn undecided_findings_are_found_by_their_ids() {
        let review = round(INTERNAL_REVIEW_ROLE, 2, &review_round_text("F-001"));
        let decided = |id: &str| format!("```pm-review-disposition-v1\n{{\"version\":1,\"reviewer_ordinal\":2,\"dispositions\":[{{\"id\":\"{id}\",\"decision\":\"rejected\",\"reason\":\"x\",\"scope\":\"\",\"prerequisite\":\"\"}}]}}\n```\n");
        for (ticket, undecided) in [(String::new(), true), (decided("F-009"), true), (decided("F-001"), false)] {
            assert_eq!(has_undecided_findings(&ticket, &review), Ok(undecided), "{ticket}");
        }
        let clean = round(INTERNAL_REVIEW_ROLE, 2, "## must-fix\n- 없음\n\n판정: 통과\n\n```pm-review-v1\n{\"version\":3,\"findings\":[],\"confirmations\":[]}\n```\n");
        assert_eq!(has_undecided_findings("", &clean), Ok(false));
        assert!(has_undecided_findings("", &round(INTERNAL_REVIEW_ROLE, 2, "블록이 없다")).is_err());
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

    /// `test_disposition_template_defaults_latest_and_honors_explicit_ordinal`.
    #[test]
    fn disposition_template_defaults_latest_and_honors_explicit_ordinal() {
        let rounds = [round(INTERNAL_REVIEW_ROLE, 1, &review_round_text("F-001")), round(INTERNAL_REVIEW_ROLE, 2, &review_round_text("F-002"))];
        let latest = render_pm_review_disposition_template("", &rounds, None, None).unwrap();
        let first = render_pm_review_disposition_template("", &rounds, Some(1), None).unwrap();
        assert!(latest.contains("\"reviewer_ordinal\":2") && latest.contains("\"id\":\"F-002\""));
        assert!(first.contains("\"reviewer_ordinal\":1") && first.contains("\"id\":\"F-001\""));
    }

    /// D8: 블록 JSON 겹침이 상한을 넘으면 계약 함수는 사유 글·위임 오류로 접지 않고 엔진 오류(`RecursionError`)로 끝낸다.
    #[test]
    fn rvrules_json_depth_is_engine_error() {
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        let reply = format!("```pm-review-v1\n{{\"version\":3,\"findings\":{deep},\"confirmations\":[]}}\n```\n");
        assert_eq!(review_collect_problem(&reply, "", &[], INTERNAL_REVIEW_ROLE).unwrap_err().kind, "깊이 초과");
        // 리뷰 오류에서 오는 깊이 초과(`From<ReviewError>`)도 Review 갈래가 아니라 엔진 오류다.
        let rounds = [round(INTERNAL_REVIEW_ROLE, 1, &format!("{REVIEW_ROUND_HEAD}{reply}"))];
        match render_pm_review_disposition_template("", &rounds, None, None) {
            Err(ContractError::Engine(error)) => assert_eq!(error.kind, "깊이 초과"),
            other => panic!("엔진 오류가 아님: {other:?}"),
        }
        // 엔진 오류로 옮길 때 갈래 이름이 남는다.
        assert_eq!(EngineError::from(ContractError::Delegate(DelegateError::new("x"))).kind, "DelegateError");
        assert_eq!(EngineError::from(ContractError::Review(malformed("x"))).kind, "PMReviewError");
    }
}
