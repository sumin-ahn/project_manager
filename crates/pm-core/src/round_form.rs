//! 라운드 "빈 양식 그대로(산출 없음)" 판정 (Python `app/round_form.py` 의 판정 부분 — 파일·프로세스 없음).

use crate::completion_rules::dod_items;
use crate::design_rules::is_design_review;
use crate::session_rules::{submit_records, without_engine_lines};
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use pm_pycompat::pyjson::{JValue, JSON_MAX_NESTING_DEPTH};
use crate::review::{
    concrete_fix_contract_notice, finding_placeholder_id, json_blocks, Block, next_finding_id_notice, refused_marker_present,
    render_architect_test_skeleton, render_pm_review_block_skeleton, render_pm_review_verify_skeleton,
    requote_verify_placeholder, CONFIRM_ROUND_SCOPE_RULE, PM_REVIEW_BLOCK, PM_REVIEW_VERIFY_BLOCK,
    PM_REVIEW_VERIFY_FORM_VALUE_KEYS, REVIEW_ROLES,
};
use crate::delegate_errors::DelegateError;
use crate::exit::EngineError;
use crate::review::{malformed, pm_review_prescription, ReviewError};
use crate::review_contract::ContractError;
use crate::review_state::{
    next_review_finding_id, parse_pm_review_accepted, pm_review_verify_template, rejected_finding_ids, review_engine_error, round_ids, verify_round_declarations,
};
use crate::round_rules::{latest_round_of_role, render_round_header, round_filename, round_header_matches, Round, RoundsError};
use crate::markdown_text::normalized_newlines;
use regex::Regex;
use std::sync::OnceLock;

const ARCHITECT_ROLE: &str = "architect";
/// 라운드 규약 위반의 Python 예외 이름(빈 양식 안에서 이름을 만들 수 없는 순번).
const ROUNDS_ERROR_NAME: &str = "RoundsError";
const DEVELOPER_REGRESSION_RULE: &str = "이 절의 비어 있지 않은 줄은 커맨드·결과 두 행뿐이다. 커맨드 줄은 빈 양식에 적힌 검증 명령 그대로 두고 결과는 rc=0 을 포함한다.";
pub(crate) const DEVELOPER_REGRESSION_HEADING: &str = "## 회귀";
pub(crate) const DEVELOPER_REGRESSION_COMMAND_PREFIX: &str = "- 커맨드: `";
pub(crate) const DEVELOPER_REGRESSION_RESULT_PREFIX: &str = "- 결과: ";
const LESSONS_HEADING: &str = "## 배운 점";
const LESSON_PLACEHOLDER: &str = "<모듈 문서에 남길 사실을 한 건씩. 없으면 \"없음\">";
const NO_LESSON: &str = "없음";
/// 시험 라운드의 절과 그 자리표시.
const QA_SECTIONS: [(&str, &str); 4] = [
    ("## 확인한 것", "- <무엇을 어느 환경에서 확인했는가>"),
    ("## 결과", "- <확인한 것>: <통과|실패>"),
    ("## 실패의 원인과 맡길 곳", "- <원인과 고칠 쪽. 없으면 \"없음\">"),
    ("## 확인하지 못한 것", "- <남은 것과 까닭. 없으면 \"없음\">"),
];

/// 설계가 정하는 완료 조건의 절과 그 자리표시. 항목마다 구현과 리뷰가 답한다.
const FINISH_HEADING: &str = "## 무엇이 통과하면 끝인가";
const FINISH_LINE: &str = "- <확인할 정상, 실패 경로 하나씩>";
/// 완료 조건의 답을 적는 절과 자리표시.
const DEVELOPER_ANSWERS_HEADING: &str = "## DoD evidence";
const DEVELOPER_ANSWER: &str = "<충족 근거>";
/// 옮길 항목이 없을 때의 줄.
const NO_ITEM: &str = "<완료 조건>";
const REVIEW_ANSWERS_HEADING: &str = "## 완료 조건";
const REVIEW_ANSWER: &str = "<충족|미충족>, <근거>";

/// 라운드 본문의 블록 JSON 이 겹침 깊이 상한을 넘었다 — Rust 판만 읽지 못하는 입력이라 "빈 양식 아님" 으로 접지
/// 않고 부르는 쪽이 엔진 오류로 올린다(파이썬은 약 9,997 까지 읽고 그 위는 `RecursionError` 로 끝난다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonDepthExceeded;

impl std::fmt::Display for JsonDepthExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JSON 겹침 깊이가 {JSON_MAX_NESTING_DEPTH} 을 넘는다")
    }
}

/// `_text_is_pending(role, text)` — 첫 줄 헤더 문법 + 빈 줄 + 본문이 빈 양식 그대로인가.
pub fn text_is_pending(role: &str, text: &str) -> Result<bool, JsonDepthExceeded> {
    let Some((first_line, rest)) = text.split_once('\n') else {
        return Ok(false);
    };
    if !round_header_matches(role, first_line.trim_end_matches('\r')) {
        return Ok(false);
    }
    let body = normalized_newlines(rest);
    let Some(body) = body.strip_prefix('\n') else {
        return Ok(false);
    };
    ticket_round_body_is_pending(role, without_engine_lines(body))
}

/// `ticket_round_body_is_pending(role, body)`. 블록 JSON 의 깊이 초과만 오류다.
pub fn ticket_round_body_is_pending(role: &str, body: &str) -> Result<bool, JsonDepthExceeded> {
    let normalized = normalized_newlines(body);
    if refused_marker_present(&normalized) {
        return Ok(false);
    }
    let form = if role == "developer" {
        let Some(verify_rows) = dev_round_form_verify_rows(&normalized)? else {
            return Ok(false);
        };
        let (readable, regression_command) = dev_round_form_regression_command(&normalized);
        if !readable {
            return Ok(false);
        }
        render_developer_round_form_body(&unanswered(&normalized, DEVELOPER_ANSWERS_HEADING, DEVELOPER_ANSWER), &verify_rows, regression_command.as_deref())
    } else if !REVIEW_ROLES.contains(&role) {
        match render_plain_role_form(role) {
            Some(form) => form,
            // 파이썬은 DelegateError 를 올린다 — 라운드 파일 이름 문법이 역할을 이미 거르므로 오지 않는다.
            None => panic!("역할별 라운드 빈 양식 미지원: {role}"),
        }
    } else {
        let Some((next_finding_id, confirmation_ids)) = round_form_prefill_ids(&normalized)? else {
            return Ok(false);
        };
        match render_review_round_form_body(role, &unanswered(&normalized, REVIEW_ANSWERS_HEADING, REVIEW_ANSWER), &confirmation_ids, Some(&next_finding_id)) {
            Ok(form) => form,
            Err(_) => return Ok(false),
        }
    };
    Ok(form_lines(&normalized) == form_lines(&form))
}

/// 본문의 `kind` 블록들. 블록 손상은 None(파이썬은 `PMReviewError` 를 판정 불가로 접는다), 깊이 초과만 오류.
fn blocks_of_kind(body: &str, kind: &str) -> Result<Option<Vec<Block>>, JsonDepthExceeded> {
    match json_blocks(body) {
        Ok(blocks) => Ok(Some(blocks.into_iter().filter(|b| b.kind == kind).collect())),
        Err(error) if error.json_too_deep => Err(JsonDepthExceeded),
        Err(_) => Ok(None),
    }
}

/// `render_ticket_growth_section_form` 의 architect·researcher·qa 빈 양식 본문. 그 밖의 역할은 None.
pub fn render_plain_role_form(role: &str) -> Option<String> {
    match role {
        "architect" => Some(format!(
            "## 경계 실측\n- <관측한 경계와 근거>\n\n## 불변식\n- <보존할 불변식>\n\n## 표면 상한\n- <허용 인터페이스와 비목표>\n\n{FINISH_HEADING}\n{FINISH_LINE}\n\n{}\n검토 판정: <설계 통과|수정 후 통과|반려>\n",
            render_architect_test_skeleton()
        )),
        "researcher" => Some(
            "## 조사 질문\n- <무엇을 확정하러 갔는가>\n\n## 실측\n- <명령/파일>: <관측값>\n\n## 판단\n- <결론>: <근거>\n\n## 미해소\n- <남은 질문 또는 없음>\n"
                .to_string(),
        ),
        "qa" => Some(QA_SECTIONS.map(|(heading, line)| format!("{heading}\n{line}\n")).join("\n")),
        _ => None,
    }
}

/// 답하는 줄들. 항목이 없으면 빈 글이다.
fn answer_lines(items: &[String], placeholder: &str) -> String {
    items.iter().map(|item| format!("- {item}: {placeholder}\n")).collect()
}

/// 답하지 않은 채 남은 줄의 항목들. 빈 양식을 다시 그려 견주는 데 쓴다.
fn unanswered(body: &str, heading: &str, placeholder: &str) -> Vec<String> {
    let tail = format!(": {placeholder}");
    let lines = plain_section(body, heading).unwrap_or_default();
    lines.iter().filter_map(|line| line.strip_prefix("- ")?.strip_suffix(&tail)).map(str::to_string).collect()
}

/// 구현과 리뷰가 하나씩 답할 항목. 티켓의 완료 조건 체크박스와, 앞 라운드 가운데 마지막으로 낸 설계의 완료 조건 절의 글머리. 같은 글은 한 번이다.
pub fn finish_items(ticket_text: &str, earlier: &[Round]) -> Vec<String> {
    let mut items = dod_items(ticket_text);
    items.extend(latest_round_of_role_with(earlier, ARCHITECT_ROLE).map(|round| finish_lines(&round.text)).unwrap_or_default());
    let mut seen: Vec<String> = Vec::new();
    items.retain(|item| !seen.contains(item) && { seen.push(item.clone()); true });
    items
}

/// 산출이 있는 마지막 라운드.
fn latest_round_of_role_with<'r>(rounds: &'r [Round], role: &str) -> Option<&'r Round> {
    rounds.iter().filter(|round| round.role == role && !round.pending).max_by_key(|round| round.ordinal)
}

/// `- <항목>: ` 줄이 없거나 뒤가 비었거나 자리표시가 남은 항목 전부.
pub fn missing_answers(round_text: &str, items: &[String], placeholder: &str) -> Vec<String> {
    let text = form_comment_re().replace_all(&normalized_newlines(round_text), "").into_owned();
    let blanks: Vec<&str> = form_placeholder_re().find_iter(placeholder).map(|found| found.as_str()).collect();
    let answered: Vec<&String> = text
        .split('\n')
        .filter_map(|line| {
            // 다른 항목의 글로 시작하는 항목이 있으면 긴 쪽의 답이다.
            let (item, answer) = items.iter().filter_map(|item| Some((item, line.strip_prefix("- ")?.strip_prefix(item.as_str())?.strip_prefix(':')?))).max_by_key(|(item, _)| item.len())?;
            (!answer.trim().is_empty() && !blanks.iter().any(|blank| answer.contains(blank))).then_some(item)
        })
        .collect();
    items.iter().filter(|item| !answered.contains(item)).cloned().collect()
}

/// 구현이나 구현을 보는 리뷰의 라운드 `ordinal` 에 답이 없는 완료 조건의 글. 항목은 지금의 티켓과 앞 라운드에서 다시 구한다. `shown` 은 라운드
/// 파일을 가리키는 글이다.
pub fn missing_answers_problem(ticket_text: &str, rounds: &[Round], round: &Round, shown: &str) -> Option<String> {
    let earlier: Vec<Round> = rounds.iter().filter(|other| other.ordinal < round.ordinal).cloned().collect();
    let (heading, placeholder) = if round.role == REVIEW_SUBJECT_ROLE { (DEVELOPER_ANSWERS_HEADING, DEVELOPER_ANSWER) } else { (REVIEW_ANSWERS_HEADING, REVIEW_ANSWER) };
    let missing = missing_answers(&round.text, &finish_items(ticket_text, &earlier), placeholder);
    let lines: String = missing.iter().map(|item| format!("\n  - {item}: {placeholder}")).collect();
    (!missing.is_empty()).then(|| format!("{shown} 의 \"{heading}\" 에 답이 없는 항목이 있다. 다음 줄을 채운다{lines}"))
}

fn render_review_round_form_body(
    role: &str,
    items: &[String],
    confirmation_ids: &[String],
    next_finding_id: Option<&str>,
) -> Result<String, crate::review::ReviewError> {
    let placeholder_id = finding_placeholder_id(role)?;
    let is_confirmation_round = confirmation_ids != [placeholder_id.clone()];
    let scope_notice = if is_confirmation_round {
        format!("<!-- {CONFIRM_ROUND_SCOPE_RULE} -->\n\n")
    } else {
        String::new()
    };
    let prefilled = next_finding_id.filter(|v| !v.is_empty() && *v != placeholder_id);
    let finding_id_notice = prefilled
        .map(|id| format!("<!-- {} -->\n", next_finding_id_notice(id)))
        .unwrap_or_default();
    let contract_notice = format!("<!-- {} -->\n", concrete_fix_contract_notice());
    let answers = if items.is_empty() { String::new() } else { format!("{REVIEW_ANSWERS_HEADING}\n{}\n", answer_lines(items, REVIEW_ANSWER)) };
    Ok(format!(
        "{scope_notice}{contract_notice}{answers}## must-fix\n{finding_id_notice}- <없음 또는 finding ID 나열({placeholder_id})·증거와 권고는 아래 블록>\n\n## 판정\n판정: <통과|반려> · finding <N>건(must-fix <N>건)\n\n{}",
        render_pm_review_block_skeleton(role, confirmation_ids, prefilled)?
    ))
}

fn render_developer_round_form_body(
    items: &[String],
    verify_rows: &[(String, Vec<(String, String)>)],
    regression_command: Option<&str>,
) -> String {
    let mut body = String::from(
        "## 변경 파일\n- `<경로>`: <변경 내용과 이유>\n\n## 신규 테스트\n- 추가한 테스트: <N개 · 파일/케이스>\n\n",
    );
    if let Some(command) = regression_command {
        body.push_str(&format!(
            "<!-- {DEVELOPER_REGRESSION_RULE} -->\n{DEVELOPER_REGRESSION_HEADING}\n{DEVELOPER_REGRESSION_COMMAND_PREFIX}{command}`\n{DEVELOPER_REGRESSION_RESULT_PREFIX}<rc=0 · 실행 결과 요약>\n\n"
        ));
    }
    let answers = if items.is_empty() { answer_lines(&[NO_ITEM.to_string()], DEVELOPER_ANSWER) } else { answer_lines(items, DEVELOPER_ANSWER) };
    body.push_str(&format!("{DEVELOPER_ANSWERS_HEADING}\n{answers}\n"));
    body.push_str("## 민감도\n- <상수/가드 임시 변경 → red, 복원 → green 실측>\n\n");
    body.push_str(&format!("{LESSONS_HEADING}\n- {LESSON_PLACEHOLDER}\n"));
    if !verify_rows.is_empty() {
        body.push('\n');
        body.push_str(&render_pm_review_verify_skeleton(verify_rows));
    }
    body
}

/// `_dev_round_form_regression_command` — (읽었는가, 명령).
fn dev_round_form_regression_command(body: &str) -> (bool, Option<String>) {
    let lines = py_splitlines(body, false);
    let Some(index) = lines.iter().position(|l| *l == DEVELOPER_REGRESSION_HEADING) else {
        return (true, None);
    };
    let line = lines.get(index + 1).copied().unwrap_or("");
    if !(line.starts_with(DEVELOPER_REGRESSION_COMMAND_PREFIX) && line.ends_with('`')) {
        return (false, None);
    }
    // 접두와 끝 백틱이 겹치는 짧은 줄은 파이썬 슬라이스처럼 빈 문자열이 된다.
    let inner_end = line.len() - 1;
    let start = DEVELOPER_REGRESSION_COMMAND_PREFIX.len();
    let command = if start <= inner_end { &line[start..inner_end] } else { "" };
    (true, Some(command.to_string()))
}

/// `_dev_round_form_verify_rows` — 판정 불가면 None, verify 블록이 없으면 빈 목록. 깊이 초과는 오류.
pub fn dev_round_form_verify_rows(body: &str) -> Result<Option<Vec<(String, Vec<(String, String)>)>>, JsonDepthExceeded> {
    let requoted = requote_verify_placeholder(body);
    Ok(blocks_of_kind(&requoted, PM_REVIEW_VERIFY_BLOCK)?.and_then(|blocks| verify_rows_of(&blocks)))
}

fn verify_rows_of(blocks: &[Block]) -> Option<Vec<(String, Vec<(String, String)>)>> {
    if blocks.is_empty() {
        return Some(Vec::new());
    }
    if blocks.len() != 1 {
        return None;
    }
    let verifications = blocks[0].value.iter().find(|(k, _)| k == "verifications").map(|(_, v)| v);
    let Some(JValue::Arr(items)) = verifications else { return None };
    let mut rows = Vec::new();
    for item in items {
        let JValue::Obj(entries) = item else { return None };
        let Some(JValue::Str(id)) = item.get("id") else { return None };
        let mut values = Vec::new();
        for key in PM_REVIEW_VERIFY_FORM_VALUE_KEYS {
            match entries.iter().find(|(k, _)| k == key).map(|(_, v)| v) {
                Some(JValue::Str(v)) => values.push((key.to_string(), v.clone())),
                _ => return None,
            }
        }
        rows.push((id.clone(), values));
    }
    Some(rows)
}

/// `_round_form_prefill_ids` — (첫 finding ID, confirmation ID 목록). 판정 불가면 None, 깊이 초과는 오류.
fn round_form_prefill_ids(body: &str) -> Result<Option<(String, Vec<String>)>, JsonDepthExceeded> {
    Ok(blocks_of_kind(body, PM_REVIEW_BLOCK)?.and_then(|blocks| prefill_ids_of(&blocks)))
}

fn prefill_ids_of(blocks: &[Block]) -> Option<(String, Vec<String>)> {
    if blocks.len() != 1 {
        return None;
    }
    let field = |key: &str| blocks[0].value.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let Some(JValue::Arr(findings)) = field("findings") else { return None };
    if findings.len() != 1 {
        return None;
    }
    let first = &findings[0];
    if !matches!(first, JValue::Obj(_)) {
        return None;
    }
    let Some(JValue::Str(first_id)) = first.get("id") else { return None };
    let Some(JValue::Arr(confirmations)) = field("confirmations") else { return None };
    let mut ids = Vec::new();
    for item in confirmations {
        if !matches!(item, JValue::Obj(_)) {
            return None;
        }
        let Some(JValue::Str(id)) = item.get("id") else { return None };
        ids.push(id.clone());
    }
    Some((first_id.clone(), ids))
}

fn form_comment_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<!--.*?-->").unwrap())
}

fn form_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^<>\n]+>").unwrap())
}

/// `_form_lines` — 주석을 지우고 꺾쇠 자리표시를 `<>` 로 바꾼 뒤 빈 줄을 뺀 줄 목록.
fn form_lines(text: &str) -> Vec<String> {
    let text = form_comment_re().replace_all(&normalized_newlines(text), "").into_owned();
    text.split('\n')
        .map(|raw| form_placeholder_re().replace_all(py_strip(raw), "<>").into_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

// ── 빈 양식 그리기 (Python `render_round_form`, `render_ticket_growth_section_form`) ─────────────────

/// 리뷰 라운드가 딛고 서는 발판 역할 — 리뷰어가 읽는 dev 증거는 이 역할의 라운드에서만 온다.
pub const REVIEW_SUBJECT_ROLE: &str = "developer";
/// developer 빈 양식의 거절 글에 적는 티켓 자리.
const FORM_TICKET_PLACEHOLDER: &str = "<T-NNNN>";

/// 그린 빈 양식과 그리는 동안 낸 경고(Python 이 표준 오류에 찍던 줄, 끝 줄바꿈 없이, 나온 차례). 부르는 쪽이 경고를 한 줄씩
/// 표준 오류에 찍는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundForm {
    pub text: String,
    pub warnings: Vec<String>,
}

/// `render_round_form` 의 실패 — 라운드 규약 거부(머리 줄, 본문 계약 거부를 옮긴 것)와 엔진 오류(깊이 초과 등).
#[derive(Debug)]
pub enum RoundFormError {
    Rounds(RoundsError),
    Engine(EngineError),
}

impl std::fmt::Display for RoundFormError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RoundFormError::Rounds(error) => write!(f, "{error}"),
            RoundFormError::Engine(error) => f.write_str(&error.detail),
        }
    }
}

/// `render_round_form(role, ticket_text, today, previous_round, rounds, regression_command)` — 라운드 파일 빈 양식(머리 줄 + 빈 줄 +
/// 역할 본문). 본문의 계약 거부(리뷰·위임 오류)는 `RoundsError` 로 옮긴다(Python `_render_round_form_body`).
pub fn render_round_form(
    role: &str,
    ticket_text: &str,
    today: &str,
    previous_round: Option<(u64, &str)>,
    rounds: &[Round],
    regression_command: Option<&str>,
) -> Result<RoundForm, RoundFormError> {
    let header = render_round_header(role, today).map_err(RoundFormError::Rounds)?;
    let body = render_ticket_growth_section_form(role, ticket_text, previous_round, rounds, regression_command).map_err(|error| match error {
        ContractError::Engine(error) => RoundFormError::Engine(error),
        other => RoundFormError::Rounds(RoundsError(other.message().to_string())),
    })?;
    Ok(RoundForm { text: format!("{header}\n\n{}", body.text), warnings: body.warnings })
}

/// `uncollected_developer_round(rounds)` — 마지막 developer 라운드가 빈 양식 그대로면 그 라운드(developer 라운드가 없거나 산출이
/// 있으면 None). 순번이 같으면 먼저 나온 라운드다(Python `max`).
pub fn uncollected_developer_round(rounds: &[Round]) -> Option<&Round> {
    let mut latest: Option<&Round> = None;
    for item in rounds.iter().filter(|item| item.role == REVIEW_SUBJECT_ROLE) {
        if latest.is_none_or(|current| item.ordinal > current.ordinal) {
            latest = Some(item);
        }
    }
    latest.filter(|item| item.pending)
}

/// `_warn_uncollected_developer_round(rounds)` 의 경고 글(경고가 없으면 None). 라운드 이름을 만들 수 없는 순번(0)은 Python 처럼
/// `RoundsError` 다.
pub fn uncollected_developer_round_warning(rounds: &[Round]) -> Result<Option<String>, RoundsError> {
    let Some(stale) = uncollected_developer_round(rounds) else { return Ok(None) };
    let name = round_filename(stale.ordinal, &stale.role)?;
    let latest_name = match latest_round_of_role(rounds, REVIEW_SUBJECT_ROLE) {
        Some(latest) => round_filename(latest.ordinal, &latest.role)?,
        None => "없음".to_string(),
    };
    Ok(Some(format!(
        "경고: 리뷰 라운드를 산출 없는 developer 라운드 위에서 준비합니다 — {name} 이 빈 양식 그대로입니다. 리뷰어 입력(`rounds/`)에 실리는 developer 산출 라운드: {latest_name}. 결함 클래스 전수·검증 근거·빈틈 보고를 이번 라운드에도 실으려면 먼저 `ticket collect` 로 돌려받은 뒤 다시 준비하세요."
    )))
}

/// developer 빈 양식의 verify 행 — 수락한 지적이 있으면 그 확인 대상 분류의 프리필 행.
fn developer_verify_rows(ticket_text: &str, rounds: &[Round]) -> Result<Vec<(String, Vec<(String, String)>)>, ReviewError> {
    let review_accepted = parse_pm_review_accepted(ticket_text, rounds)?;
    let missing_contracts: Vec<&str> = review_accepted
        .accepted
        .iter()
        .filter(|(finding, _)| finding.fix_contract.is_none())
        .map(|(finding, _)| finding.id.as_str())
        .collect();
    if !missing_contracts.is_empty() {
        return Err(malformed(format!("fix 입력 reviewer 수정·테스트 계약 누락: {}", missing_contracts.join(", "))));
    }
    Ok(pm_review_verify_template(ticket_text, rounds, None)?.form_prefill_rows())
}

/// 절 하나의 줄들. 다음 `## ` 제목이나 엔진이 읽는 블록(```` ```pm- ````) 앞에서 끝난다. 주석은 뺀다. 절이 없으면 None 이다.
pub(crate) fn plain_section(text: &str, heading: &str) -> Option<Vec<String>> {
    let text = form_comment_re().replace_all(&normalized_newlines(text), "").into_owned();
    let (mut found, mut fenced): (Option<Vec<String>>, bool) = (None, false);
    for line in text.split('\n') {
        let fence = line.trim_start().starts_with("```");
        match &mut found {
            None if !fenced && line.trim_end() == heading => found = Some(Vec::new()),
            None => {}
            Some(_) if !fenced && (line.starts_with("## ") || line.starts_with("```pm-")) => break,
            Some(lines) => lines.push(line.trim_end().to_string()),
        }
        fenced ^= fence;
    }
    found
}

/// 글머리(`- `, `* `, `1. `) 뒤의 글.
fn bullet(line: &str) -> Option<&str> {
    let numbered = line.split_once(". ").filter(|(number, _)| !number.is_empty() && number.chars().all(|character| character.is_ascii_digit())).map(|(_, rest)| rest);
    // 줄 끝의 공백은 이미 뗐다.
    let empty = matches!(line, "-" | "*").then_some("");
    empty.or_else(|| line.strip_prefix("- ")).or_else(|| line.strip_prefix("* ")).or(numbered)
}

/// 구현 라운드에 적은 배운 점. 맨 앞 칸의 글머리마다 한 건이고 그 뒤의 줄은 앞의 건에 든다. 글머리가 없으면 글 전체가 한 건이다. `없음` 이면
/// 빈 목록이고, 절이 없거나 비었거나 자리표시가 남았으면 None 이다.
pub fn lessons(round_text: &str) -> Option<Vec<String>> {
    let lines = plain_section(round_text, LESSONS_HEADING)?;
    let mut found: Vec<String> = Vec::new();
    for line in &lines {
        match (bullet(line), found.last_mut()) {
            (Some(text), _) => found.push(text.to_string()),
            (None, Some(last)) => last.push_str(&format!("\n{line}")),
            (None, None) if !line.is_empty() => found.push(line.clone()),
            (None, None) => {}
        }
    }
    let found: Vec<String> = found.iter().map(|text| text.trim().to_string()).filter(|text| !text.is_empty()).collect();
    if found.is_empty() || found.iter().any(|text| text.contains(LESSON_PLACEHOLDER)) {
        return None;
    }
    Some(found.into_iter().filter(|text| text.trim_end_matches('.') != NO_LESSON).collect())
}

/// 시험 라운드를 제출할 수 없는 까닭 — 없거나 빈 절, 자리표시가 남은 절.
pub fn qa_submit_problem(round_text: &str) -> Option<String> {
    let empty = |heading: &str, form: &str| plain_section(round_text, heading).is_none_or(|lines| lines.iter().all(|line| line.is_empty()) || lines.iter().any(|line| line == form));
    let missing: Vec<&str> = QA_SECTIONS.into_iter().filter(|(heading, form)| empty(heading, form)).map(|(heading, _)| heading).collect();
    (!missing.is_empty()).then(|| format!("빈 절이 있다: {}. 적을 것이 없으면 `- {NO_LESSON}` 이라고 적는다", missing.join(", ")))
}

/// 설계나 조사 라운드를 제출할 수 없는 까닭. 빈 양식 그대로, 설계의 완료 조건 절에 항목이 없음.
pub fn plain_submit_problem(role: &str, round: &Round) -> Option<String> {
    if round.pending {
        return Some(format!("{} 이 빈 양식 그대로다. 알아낸 것과 정한 것을 적는다", round.file_name));
    }
    if role != ARCHITECT_ROLE || !finish_lines(&round.text).is_empty() {
        return None;
    }
    Some(format!("{} 의 `{FINISH_HEADING}` 절에 항목이 없다. 절이 없으면 만들고, 확인할 것을 `- ` 로 하나씩 적는다", round.file_name))
}

/// 설계 라운드의 완료 조건 절에 맨 앞 칸으로 적은 항목들. 자리표시는 뺀다.
fn finish_lines(round_text: &str) -> Vec<String> {
    let lines = plain_section(round_text, FINISH_HEADING).unwrap_or_default();
    let items = lines.iter().filter(|line| *line != FINISH_LINE).filter_map(|line| bullet(line)).map(str::trim);
    items.filter(|item| !item.is_empty()).map(str::to_string).collect()
}

/// 구현 라운드 `ordinal` 을 제출할 수 없는 까닭 — 빈 양식 그대로, 양식이 실은 확인 행을 지움, 확인 블록을 읽을 수 없음, 배운 점이 빔. 양식이 실었던
/// 행은 그 라운드보다 앞의 라운드로 다시 구한다.
pub fn developer_submit_problem(ticket_text: &str, rounds: &[Round], ordinal: u64) -> Result<Option<String>, EngineError> {
    let Some(round) = rounds.iter().find(|round| round.ordinal == ordinal && round.role == REVIEW_SUBJECT_ROLE) else {
        return Ok(Some(format!("구현 라운드 {ordinal} 이 없다")));
    };
    if round.pending {
        return Ok(Some(format!("{} 이 빈 양식 그대로다. 한 일과 확인한 것을 적는다", round.file_name)));
    }
    let unreadable = |error: ReviewError| -> Result<Option<String>, EngineError> {
        if error.json_too_deep {
            return Err(review_engine_error(error));
        }
        Ok(Some(format!("{} 의 {PM_REVIEW_VERIFY_BLOCK} 블록을 읽을 수 없다: {}", round.file_name, error.message)))
    };
    let earlier: Vec<Round> = rounds.iter().filter(|round| round.ordinal < ordinal).cloned().collect();
    let form_rows = if earlier.is_empty() {
        Vec::new()
    } else {
        match developer_verify_rows(ticket_text, &earlier) {
            Ok(rows) => rows,
            // 라운드를 열 때도 경고 뒤 확인 행 없는 양식을 만든 경우다.
            Err(error) if !error.json_too_deep => Vec::new(),
            Err(error) => return Err(review_engine_error(error)),
        }
    };
    let (filled, unfilled) = match verify_round_declarations(ordinal, &round.text) {
        Ok(declared) => declared,
        Err(error) => return unreadable(error),
    };
    let deleted: Vec<&str> =
        form_rows.iter().map(|(id, _)| id.as_str()).filter(|id| !filled.contains_key(*id) && !unfilled.iter().any(|seen| seen == id)).collect();
    if !deleted.is_empty() {
        return Ok(Some(format!("{} 에서 양식에 실린 확인 행을 지웠다: {}. 행은 지우지 말고 값만 고친다", round.file_name, deleted.join(", "))));
    }
    Ok(lessons(&round.text).is_none().then(|| {
        format!("{} 의 `{LESSONS_HEADING}` 절이 비었다. 절이 없으면 만들고, 모듈 문서에 남길 사실을 `- ` 로 한 건씩 적는다. 없으면 `- {NO_LESSON}` 이라고 적는다", round.file_name)
    }))
}

fn developer_form(
    ticket_text: &str,
    rounds: &[Round],
    regression_command: Option<&str>,
) -> Result<RoundForm, ContractError> {
    let mut warnings = Vec::new();
    let mut verify_rows = Vec::new();
    if !rounds.is_empty() {
        match developer_verify_rows(ticket_text, rounds) {
            Ok(rows) => verify_rows = rows,
            Err(error) if error.json_too_deep => return Err(error.into()),
            Err(error) if error.code.blocks_developer_form() => {
                // 판정을 세우지 못한 두 상태는 낮추지 않고 거부한다(예약 전이라 남는 것이 없다).
                let code = error.code;
                let message = format!(
                    "판정을 세우지 못해 developer 라운드 빈 양식을 만들 수 없습니다[{}]: {}\n  · {}",
                    code.as_str(),
                    error.message,
                    pm_review_prescription(code, FORM_TICKET_PLACEHOLDER, &error.channels)
                );
                return Err(ContractError::Review(ReviewError { code, ..malformed(message) }));
            }
            Err(error) => warnings.push(format!("경고: 수락한 리뷰 지적을 해소할 수 없어 verify 블록 없는 빈 양식을 만듭니다: {}", error.message)),
        }
    }
    Ok(RoundForm { text: render_developer_round_form_body(&finish_items(ticket_text, rounds), &verify_rows, regression_command), warnings })
}

fn review_form(
    role: &str,
    ticket_text: &str,
    previous_round: Option<(u64, &str)>,
    rounds: &[Round],
) -> Result<RoundForm, ContractError> {
    let mut warnings: Vec<String> = Vec::new();
    let warning = uncollected_developer_round_warning(rounds)
        .map_err(|error| ContractError::Engine(EngineError::new(ROUNDS_ERROR_NAME, error.0)))?;
    warnings.extend(warning);
    let placeholder_id = finding_placeholder_id(role)?;
    let mut confirmation_ids = vec![placeholder_id.clone()];
    if let Some((previous_ordinal, previous_text)) = previous_round {
        if !refused_marker_present(previous_text) {
            let prefilled = round_ids(role, previous_ordinal, previous_text).and_then(|ids| {
                let rejected = rejected_finding_ids(ticket_text, role, previous_ordinal)?;
                Ok(ids.into_iter().filter(|id| !rejected.contains(id)).collect::<Vec<_>>())
            });
            match prefilled {
                Ok(ids) => confirmation_ids = ids,
                Err(error) if error.json_too_deep => return Err(error.into()),
                Err(error) => warnings.push(format!(
                    "경고: 직전 {role} 라운드의 finding ID prefill을 해소할 수 없어 {placeholder_id} 자리표시 빈 양식으로 낮춰 만듭니다: ordinal={previous_ordinal} · {}",
                    error.message
                )),
            }
        }
    }
    let next_finding_id = next_review_finding_id(ticket_text, role, rounds)?;
    // 설계를 보는 리뷰는 구현의 완료 조건에 답하지 않는다.
    let submitted: Vec<Round> = rounds.iter().filter(|round| !submit_records(&round.text).is_empty()).cloned().collect();
    let items = if is_design_review(&submitted, u64::MAX) { Vec::new() } else { finish_items(ticket_text, rounds) };
    let text = render_review_round_form_body(role, &items, &confirmation_ids, Some(&next_finding_id))?;
    Ok(RoundForm { text, warnings })
}

/// `render_ticket_growth_section_form(role, ticket_text, previous_round, rounds, regression_command)` — 라운드 예약이 넣을 역할별
/// 본문 빈 양식. developer 는 판정을 세우지 못한 두 상태(PM 미판정·선행 결정 필요)는 리뷰 오류,
/// 그 밖의 수락 지적 판독 실패는 경고 뒤 verify 블록 없는 빈 양식이다. 리뷰 역할은 직전 라운드 ID 를 미리 채우고 해소하지
/// 못하면 경고 뒤 자리표시 빈 양식이다. 블록 JSON 깊이 초과는 엔진 오류다.
pub fn render_ticket_growth_section_form(
    role: &str,
    ticket_text: &str,
    previous_round: Option<(u64, &str)>,
    rounds: &[Round],
    regression_command: Option<&str>,
) -> Result<RoundForm, ContractError> {
    if role == REVIEW_SUBJECT_ROLE {
        return developer_form(ticket_text, rounds, regression_command);
    }
    if let Some(text) = render_plain_role_form(role) {
        return Ok(RoundForm { text, warnings: Vec::new() });
    }
    if !REVIEW_ROLES.contains(&role) {
        return Err(DelegateError::new(format!("역할별 라운드 빈 양식 미지원: {role}")).into());
    }
    review_form(role, ticket_text, previous_round, rounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// developer 라운드에 verify 울타리가 있는데 읽지 못하면(자리표시자 그대로 편집 중) 산출 없음이 아니다(Python
    /// `test_pm_review_verify.py::test_pending_placeholder_verify_block_is_not_a_valid_edit`).
    #[test]
    fn pending_placeholder_verify_block_is_not_a_valid_edit() {
        let broken = format!(
            "## 변경 파일\n- `x`: y\n\n## 신규 테스트\n- 1\n\n## 회귀\n- 커맨드: `x`\n- 결과: ok\n\n## DoD evidence\n- x\n\n## 민감도\n- x\n\n```{}\nnot json\n```\n",
            crate::review::PM_REVIEW_VERIFY_BLOCK
        );
        assert_eq!(ticket_round_body_is_pending("developer", &broken), Ok(false));
    }

    fn drawn(role: &str, ticket: &str, earlier: &[Round]) -> String {
        render_round_form(role, ticket, "2026-12-25", None, earlier, None).unwrap().text
    }

    /// 완료 조건은 양식의 줄로 옮긴다. 넘긴 항목은 옮기지 않고, 답하지 않은 양식은 여전히 빈 양식이다. 항목이 없으면 앞의 양식 그대로다.
    #[test]
    fn finish_items_become_lines_to_answer() {
        let ticket = "# T-1\n\n## 완료 조건 (Definition of Done)\n- [ ] 빈 칸을 거절한다\n- [x] 합계: 0 원도 받는다\n- [>] 다음에 (이월: T-2)\n\n## 참고\n- 없음\n";
        let design = Round { ordinal: 1, role: "architect".into(), file_name: "01-architect.md".into(), text: "## 설계 (architect · 2026-12-25)\n\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n- 표가 그대로다\n  - 안쪽 줄\n".into(), pending: false };
        let items = finish_items(ticket, std::slice::from_ref(&design));
        assert_eq!(items, ["빈 칸을 거절한다", "합계: 0 원도 받는다", "표가 그대로다"]);
        let developer = drawn("developer", ticket, std::slice::from_ref(&design));
        assert!(developer.contains("## DoD evidence\n- 빈 칸을 거절한다: <충족 근거>\n- 합계: 0 원도 받는다: <충족 근거>\n- 표가 그대로다: <충족 근거>\n\n## 민감도"), "{developer}");
        let review = drawn("code-reviewer", ticket, &[]);
        assert!(review.contains("## 완료 조건\n- 빈 칸을 거절한다: <충족|미충족>, <근거>\n- 합계: 0 원도 받는다: <충족|미충족>, <근거>\n\n## must-fix\n"), "{review}");
        assert_eq!((text_is_pending("developer", &developer), text_is_pending("code-reviewer", &review)), (Ok(true), Ok(true)));
        assert_eq!(text_is_pending("developer", &developer.replacen("<충족 근거>", "시험 a", 1)), Ok(false));
        assert_eq!(text_is_pending("code-reviewer", &review.replacen("<충족|미충족>, <근거>", "충족, 봤다", 1)), Ok(false));
        assert!(drawn("developer", "# T-1\n", &[]).contains("## DoD evidence\n- <완료 조건>: <충족 근거>\n"));
        assert!(!drawn("code-reviewer", "# T-1\n", &[]).contains("## 완료 조건"));
        // 설계를 보는 리뷰에는 싣지 않는다.
        let record = crate::session_rules::SubmitRecord { submitted: "2026-12-25T00:00:00+09:00".into(), by: "architect".into(), harness: "claude".into(), model: None, commits: Vec::new(), tests: Vec::new(), pm: "x".into(), extra: Vec::new() };
        let submitted = Round { text: crate::session_rules::with_submit_record(&design.text, &record), ..design };
        assert!(!drawn("code-reviewer", ticket, &[submitted]).contains("## 완료 조건"));
    }

    /// 빈 답, 자리표시가 남은 답, 지운 줄, 맡긴 뒤 더한 항목은 빠진 답이다.
    #[test]
    fn unanswered_items_are_listed() {
        let items: Vec<String> = ["하나", "하나: 둘", "셋", "넷", "다섯"].map(String::from).to_vec();
        let round = "## DoD evidence\n- 하나: 둘: 시험 b\n- 셋: <충족 근거>\n- 넷:   \n<!-- - 다섯: 주석 -->\n";
        assert_eq!(missing_answers(round, &items, DEVELOPER_ANSWER), ["하나", "셋", "넷", "다섯"]);
        let review = "## 완료 조건\n- 하나: 충족, <근거>\n- 하나: 둘: 미충족, 표가 비었다\n";
        assert_eq!(missing_answers(review, &items[..2], REVIEW_ANSWER), ["하나"]);
        let round = Round { ordinal: 2, role: "developer".into(), file_name: "02-developer.md".into(), text: "- 하나: 시험 a\n".into(), pending: false };
        assert_eq!(missing_answers_problem("## 완료 조건\n- [ ] 하나\n", std::slice::from_ref(&round), &round, "T-1/02-developer.md"), None);
        let problem = missing_answers_problem("## 완료 조건\n- [ ] 하나\n- [ ] 새 항목\n", std::slice::from_ref(&round), &round, "T-1/02-developer.md").unwrap();
        assert_eq!(problem, "T-1/02-developer.md 의 \"## DoD evidence\" 에 답이 없는 항목이 있다. 다음 줄을 채운다\n  - 새 항목: <충족 근거>");
    }

    const HEADER_DEV: &str = "## 구현 보충 (developer · 2026-12-01)\n\n";
    /// 설계 근거를 푼 명세(설계 완료 선언과 설계 절).
    const DESIGN_DONE_TICKET: &str = "---\nid: T-XXXX\ndesign: done\n---\n## 설계\n- **경계 실측**: 기계 테스트 픽스처\n- **불변식**: 이 파일의 기준 밖\n- **표면 상한**: 픽스처 1건\n- **테스트 전략**: 정상·실패 경로\n\n";
    const DEVELOPER_FORM_NO_REGRESSION: &str = "## 변경 파일\n- `<경로>`: <변경 내용과 이유>\n\n## 신규 테스트\n- 추가한 테스트: <N개 · 파일/케이스>\n\n## DoD evidence\n- <완료 조건>: <충족 근거>\n\n## 민감도\n- <상수/가드 임시 변경 → red, 복원 → green 실측>\n\n## 배운 점\n- <모듈 문서에 남길 사실을 한 건씩. 없으면 \"없음\">\n";

    fn round(ordinal: u64, role: &str, text: &str) -> Round {
        Round { ordinal, role: role.into(), file_name: format!("{ordinal:02}-{role}.md"), text: text.into(), pending: false }
    }

    /// 빈 양식 글의 `pm-review-v1` 블록 confirmation ID.
    fn confirmation_ids(form: &str) -> Vec<String> {
        let block = json_blocks(form).unwrap().into_iter().find(|block| block.kind == PM_REVIEW_BLOCK).expect("리뷰 블록");
        let Some(JValue::Arr(items)) = block.get("confirmations") else { panic!("confirmations") };
        items.iter().map(|item| item.get("id").and_then(JValue::as_str).unwrap().to_string()).collect()
    }

    /// `test_legacy_previous_round_prefill_degrades_to_placeholder` — 블록 없는 옛 직전 라운드는 경고 뒤 자리표시로 낮춘다.
    #[test]
    fn rvrules_legacy_previous_round_prefill_degrades_to_placeholder() {
        let previous = "## 리뷰 (code-reviewer · 2026-08-17)\n\n판정: 통과\n\n## must-fix\n- 없음\n\nlegacy reviewer ordinal 1\n";
        let form = render_ticket_growth_section_form("code-reviewer", "", Some((1, previous)), &[], None).unwrap();
        assert_eq!(confirmation_ids(&form.text), ["F-NNN"]);
        assert_eq!(form.warnings.len(), 1);
        assert!(form.warnings[0].contains("F-NNN 자리표시 빈 양식으로 낮춰 만듭니다"), "{:?}", form.warnings);
    }

    /// `test_refused_previous_round_is_not_a_prefill_source`(표 9-4) — 거부 표시가 있는 직전 라운드는 확인 대상을 공급하지 않는다.
    #[test]
    fn rvrules_refused_previous_round_is_not_a_prefill_source() {
        let refused_line = crate::review_contract::pm_review_refused_line("additional-reviewer");
        let previous = format!(
            "## 추가 리뷰 (additional-reviewer · 2026-08-17)\n\n{refused_line}\n\n판정: 반려\n\n```pm-review-v1\n{{\"version\":3,\"findings\":[],\"confirmations\":[{{\"id\":\"X-001\",\"status\":\"resolved\",\"evidence\":\"e\"}}]}}\n```\n"
        );
        let form = render_ticket_growth_section_form("additional-reviewer", "", Some((1, &previous)), &[], None).unwrap();
        assert_eq!(confirmation_ids(&form.text), ["X-NNN"]);
        assert!(form.warnings.is_empty());
    }

    /// `test_seed_has_no_fence_when_accepted_is_empty` — 라운드가 없으면 verify 블록도 `## 회귀` 절도 없다.
    #[test]
    fn rvrules_seed_has_no_fence_when_accepted_is_empty() {
        let form = render_ticket_growth_section_form("developer", DESIGN_DONE_TICKET, None, &[], None).unwrap();
        assert_eq!(form, RoundForm { text: DEVELOPER_FORM_NO_REGRESSION.into(), warnings: Vec::new() });
        assert!(!form.text.contains(PM_REVIEW_VERIFY_BLOCK));
    }

    /// `test_seed_degrades_without_fence_when_review_output_is_malformed` — 깨진 리뷰 산출은 경고 뒤 verify 블록 없는 빈 양식이다.
    #[test]
    fn rvrules_seed_degrades_without_fence_when_review_output_is_malformed() {
        let broken = round(1, "code-reviewer", "## 리뷰 (code-reviewer · 2026-08-22)\n\n```pm-review-v1\nnot json\n```\n");
        let form = render_ticket_growth_section_form("developer", DESIGN_DONE_TICKET, None, &[broken], None).unwrap();
        assert_eq!(form.text, DEVELOPER_FORM_NO_REGRESSION);
        assert_eq!(form.warnings.len(), 1);
        assert!(form.warnings[0].starts_with("경고: 수락한 리뷰 지적을 해소할 수 없어"), "{:?}", form.warnings);
    }

    /// `test_accepted_zero_developer_seed_bytes_are_pinned` — 검증 명령이 있으면 `## 회귀` 커맨드 줄에 실린다.
    #[test]
    fn rvrules_accepted_zero_developer_seed_bytes_are_pinned() {
        let want = "## 변경 파일\n- `<경로>`: <변경 내용과 이유>\n\n## 신규 테스트\n- 추가한 테스트: <N개 · 파일/케이스>\n\n<!-- 이 절의 비어 있지 않은 줄은 커맨드·결과 두 행뿐이다. 커맨드 줄은 빈 양식에 적힌 검증 명령 그대로 두고 결과는 rc=0 을 포함한다. -->\n## 회귀\n- 커맨드: `make check`\n- 결과: <rc=0 · 실행 결과 요약>\n\n## DoD evidence\n- <완료 조건>: <충족 근거>\n\n## 민감도\n- <상수/가드 임시 변경 → red, 복원 → green 실측>\n\n## 배운 점\n- <모듈 문서에 남길 사실을 한 건씩. 없으면 \"없음\">\n";
        assert_eq!(render_ticket_growth_section_form("developer", DESIGN_DONE_TICKET, None, &[], Some("make check")).unwrap().text, want);
    }

    /// `test_round_seed_is_the_role_header_plus_the_delegate_skeleton`.
    #[test]
    fn rvrules_round_seed_is_the_role_header_plus_the_delegate_skeleton() {
        let seed = render_round_form("developer", DESIGN_DONE_TICKET, "2026-01-02", None, &[], None).unwrap();
        let body = render_ticket_growth_section_form("developer", DESIGN_DONE_TICKET, None, &[], None).unwrap();
        assert_eq!(seed.text, format!("## 구현 보충 (developer · 2026-01-02)\n\n{}", body.text));
    }

    /// `test_review_round_seed_carries_the_review_block_skeleton`.
    #[test]
    fn rvrules_review_round_seed_carries_the_review_block_skeleton() {
        let seed = render_round_form("code-reviewer", DESIGN_DONE_TICKET, "2026-01-02", None, &[], None).unwrap();
        assert!(seed.text.starts_with("## 리뷰 (code-reviewer · 2026-01-02)\n\n"));
        let body = render_ticket_growth_section_form("code-reviewer", DESIGN_DONE_TICKET, None, &[], None).unwrap();
        assert!(seed.text.contains(&body.text));
        assert!(body.text.contains("```pm-review-v1\n"));
    }

    #[test]
    fn untouched_developer_form_is_pending() {
        let body = render_developer_round_form_body(&[], &[], Some("python3 -m pytest tests/ -q"));
        assert_eq!(text_is_pending("developer", &format!("{HEADER_DEV}{body}")), Ok(true));
        let filled = body.replace("<경로>", "src/a.rs");
        assert_eq!(text_is_pending("developer", &format!("{HEADER_DEV}{filled}")), Ok(false));
    }

    #[test]
    fn lessons_are_one_per_bullet() {
        let read = |body: &str| lessons(&format!("## 민감도\n- x\n\n## 배운 점\n{body}"));
        let texts = |items: &[&str]| Some(items.iter().map(|item| item.to_string()).collect::<Vec<_>>());
        assert_eq!(read("- 첫째\r\n  이어짐\r\n* 둘째 Vec<T>\r\n1. 셋째\r\n"), texts(&["첫째\n  이어짐", "둘째 Vec<T>", "셋째"]));
        assert_eq!(read("- 예\n```\n## 제목이 아니다\n```\n\n```pm-review-verify-v1\n{}\n```\n"), texts(&["예\n```\n## 제목이 아니다\n```"]));
        assert_eq!(read("글머리 없이\n두 줄\n\n<!-- pm {\"submitted\": 1} -->\n"), texts(&["글머리 없이\n두 줄"]));
        for none in ["없음\n", "- 없음\n", "\n- 없음.\n\n## 다음\n- x\n"] {
            assert_eq!(read(none), Some(Vec::new()), "{none:?}");
        }
        let form = render_developer_round_form_body(&[], &[], None);
        for empty in ["", "\n<!-- 말 -->\n", "- \n"] {
            assert_eq!(read(empty), None, "{empty:?}");
        }
        assert_eq!((lessons(&form), lessons("## 민감도\n- x\n")), (None, None), "자리표시, 절 없음");
        assert_eq!(lessons(&form.replace(LESSON_PLACEHOLDER, "하나")), texts(&["하나"]));
    }

    #[test]
    fn developer_and_qa_rounds_need_their_answers() {
        let filled = render_developer_round_form_body(&[], &[], None).replace("<경로>", "a.rs");
        let problem = |text: &str| developer_submit_problem("", &[round(1, "developer", text)], 1).unwrap();
        assert!(problem(&filled).unwrap().contains("`## 배운 점` 절이 비었다"));
        assert!(problem(filled.split("## 배운 점").next().unwrap()).unwrap().contains("절이 없으면 만들고"));
        assert_eq!(problem(&filled.replace(LESSON_PLACEHOLDER, "없음")), None);

        let form = render_plain_role_form("qa").unwrap();
        assert_eq!(text_is_pending("qa", &format!("## 시험 (qa · 2026-12-01)\n\n{form}")), Ok(true));
        assert!(qa_submit_problem(&form).unwrap().starts_with("빈 절이 있다: ## 확인한 것, ## 결과, ## 실패의 원인과 맡길 곳, ## 확인하지 못한 것."));
        let answered = QA_SECTIONS.map(|(heading, _)| format!("{heading}\n- 없음\n")).join("\n");
        assert_eq!(qa_submit_problem(&answered), None);
        assert!(qa_submit_problem(&answered.replace("## 결과\n- 없음", "## 결과\n")).unwrap().contains(": ## 결과."));
    }

    #[test]
    fn untouched_review_form_is_pending_with_prefill() {
        let ids = vec!["F-001".to_string()];
        let body = render_review_round_form_body("code-reviewer", &[], &ids, Some("F-004")).unwrap();
        let text = format!("## 리뷰 (code-reviewer · 2026-12-01)\n\n{body}");
        assert_eq!(text_is_pending("code-reviewer", &text), Ok(true));
        assert_eq!(text_is_pending("code-reviewer", &text.replace("\"id\":\"F-004\"", "\"id\":\"F-005\",\"x\":1")), Ok(false));
    }

    /// Python `test_ticket_rounds.py` 의 헤더 변형 셋 — 날짜만 다른 헤더·사람이 고른 헤더 라벨은 여전히 빈 양식이고, 날짜가 빠진 헤더는
    /// 라운드 헤더가 아니라 빈 양식이라 단정하지 않는다(`test_seed_with_only_a_different_header_date_is_still_pending`,
    /// `test_a_seed_with_a_custom_header_label_is_still_pending`, `test_a_header_that_lost_its_date_is_not_pending`).
    #[test]
    fn header_date_and_label_do_not_decide_pending_but_a_dateless_header_does() {
        let body = render_developer_round_form_body(&[], &[], None);
        assert_eq!(text_is_pending("developer", &format!("## 구현 보충 (developer · 2030-12-31)\n\n{body}")), Ok(true));
        assert_eq!(text_is_pending("developer", &format!("## 구현 보충(2차) (developer · 2026-01-02)\n\n{body}")), Ok(true));
        assert_eq!(text_is_pending("developer", &format!("## 구현 보충\n\n{body}")), Ok(false));
    }

    /// Python `test_filling_the_confirmation_status_ends_pending`·`test_a_round_whose_review_block_is_broken_is_not_pending` — 리뷰 빈
    /// 양식은 ID 만 자유롭다. 확인 상태 값을 채우면 산출이고, 블록을 읽지 못하면 빈 양식이라 단정하지 않는다.
    #[test]
    fn filled_confirmation_or_broken_review_block_is_not_pending() {
        let ids = vec!["F-001".to_string()];
        let body = render_review_round_form_body("code-reviewer", &[], &ids, Some("F-002")).unwrap();
        let text = format!("## 리뷰 (code-reviewer · 2026-12-01)\n\n{body}");
        assert_eq!(text_is_pending("code-reviewer", &text), Ok(true));
        let filled = text.replace("<resolved|unresolved|regressed>", "resolved");
        assert_ne!(filled, text);
        assert_eq!(text_is_pending("code-reviewer", &filled), Ok(false));
        let broken = text.replace("\"confirmations\"", "\"confirmations");
        assert_ne!(broken, text);
        assert_eq!(text_is_pending("code-reviewer", &broken), Ok(false));
    }

    #[test]
    fn untouched_architect_form_is_pending() {
        let text = format!("## 설계 (architect · 2026-12-01)\n\n{}", render_plain_role_form("architect").unwrap());
        assert_eq!(text_is_pending("architect", &text), Ok(true));
        assert_eq!(text_is_pending("developer", &text), Ok(false));
    }

    #[test]
    fn header_must_be_followed_by_blank_line() {
        let body = render_plain_role_form("researcher").unwrap();
        assert_eq!(text_is_pending("researcher", &format!("## 조사 (researcher · 2026-12-01)\n{body}")), Ok(false));
    }

    /// HTML 주석 안 `pm-review-disposition-v1` 울타리에 전체 깊이 `depth`(객체 1 + 배열) JSON 을 둔 본문.
    fn body_with_commented_block(form: &str, depth: usize) -> String {
        let arrays = depth - 1;
        format!("{form}\n<!--\n```pm-review-disposition-v1\n{{\"a\":{}{}}}\n```\n-->\n", "[".repeat(arrays), "]".repeat(arrays))
    }

    #[test]
    fn deep_json_round_body_is_an_error() {
        let developer = render_developer_round_form_body(&[], &[], None);
        // 주석 안 블록은 맞댐에서 빠지므로 얕은 JSON 이면 손대지 않은 빈 양식 그대로다(파이썬과 같다).
        for depth in [3, 128] {
            assert_eq!(ticket_round_body_is_pending("developer", &body_with_commented_block(&developer, depth)), Ok(true));
        }
        // 깊이 129 부터는 "산출 있음" 으로 접지 않고 오류다(파이썬은 9,997 까지 참).
        for depth in [129, 201] {
            let body = body_with_commented_block(&developer, depth);
            assert_eq!(ticket_round_body_is_pending("developer", &body), Err(JsonDepthExceeded));
            assert_eq!(text_is_pending("developer", &format!("{HEADER_DEV}{body}")), Err(JsonDepthExceeded));
        }
        // 리뷰 역할(확인 대상 프리필 자리)도 같다.
        let ids = vec!["F-001".to_string()];
        let review = render_review_round_form_body("code-reviewer", &[], &ids, Some("F-004")).unwrap();
        assert_eq!(ticket_round_body_is_pending("code-reviewer", &body_with_commented_block(&review, 128)), Ok(true));
        assert_eq!(ticket_round_body_is_pending("code-reviewer", &body_with_commented_block(&review, 129)), Err(JsonDepthExceeded));
        // 깊이 초과가 아닌 형식 실패(깨진 JSON, 블록 둘)는 지금처럼 "빈 양식 아님" 이다.
        let broken = format!("{developer}\n<!--\n```pm-review-disposition-v1\n{{\"a\":}}\n```\n-->\n");
        assert_eq!(ticket_round_body_is_pending("developer", &broken), Ok(false));
        assert_eq!(ticket_round_body_is_pending("code-reviewer", &format!("{review}\n{}", render_pm_review_block_skeleton("code-reviewer", &ids, None).unwrap())), Ok(false));
        assert_eq!(JsonDepthExceeded.to_string(), "JSON 겹침 깊이가 128 을 넘는다");
    }
}
