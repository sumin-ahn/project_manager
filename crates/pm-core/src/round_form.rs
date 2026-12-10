//! 라운드 "빈 양식 그대로(산출 없음)" 판정 (Python `app/round_form.py` 의 판정 부분 — 파일·프로세스 없음).

use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use pm_pycompat::pyjson::{JValue, JSON_MAX_NESTING_DEPTH};
use crate::review::{
    concrete_fix_contract_notice, finding_placeholder_id, json_blocks, Block, next_finding_id_notice, refused_marker_present,
    render_architect_test_skeleton, render_pm_review_block_skeleton, render_pm_review_verify_skeleton,
    requote_verify_placeholder, CONFIRM_ROUND_SCOPE_RULE, PM_REVIEW_BLOCK, PM_REVIEW_VERIFY_BLOCK,
    PM_REVIEW_VERIFY_FORM_VALUE_KEYS, REVIEW_ROLES,
};
use crate::round_rules::round_header_matches;
use crate::markdown_text::normalized_newlines;
use regex::Regex;
use std::sync::OnceLock;

const DEVELOPER_REGRESSION_RULE: &str = "이 절의 비어 있지 않은 줄은 커맨드·결과 두 행뿐이다. 커맨드 줄은 빈 양식에 적힌 검증 명령 그대로 두고 결과는 rc=0 을 포함한다.";
pub(crate) const DEVELOPER_REGRESSION_HEADING: &str = "## 회귀";
pub(crate) const DEVELOPER_REGRESSION_COMMAND_PREFIX: &str = "- 커맨드: `";
pub(crate) const DEVELOPER_REGRESSION_RESULT_PREFIX: &str = "- 결과: ";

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
    ticket_round_body_is_pending(role, body)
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
        render_developer_round_form_body(&verify_rows, regression_command.as_deref())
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
        match render_review_round_form_body(role, &confirmation_ids, Some(&next_finding_id)) {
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

/// `render_ticket_growth_section_form` 의 architect·researcher 빈 양식 본문. 그 밖의 역할은 None.
pub fn render_plain_role_form(role: &str) -> Option<String> {
    match role {
        "architect" => Some(format!(
            "## 경계 실측\n- <관측한 경계와 근거>\n\n## 불변식\n- <보존할 불변식>\n\n## 표면 상한\n- <허용 인터페이스와 비목표>\n\n## 테스트 전략\n- <검증할 정상·실패 경로>\n\n{}\n검토 판정: <설계 통과|수정 후 통과|반려>\n",
            render_architect_test_skeleton()
        )),
        "researcher" => Some(
            "## 조사 질문\n- <무엇을 확정하러 갔는가>\n\n## 실측\n- <명령/파일>: <관측값>\n\n## 판단\n- <결론>: <근거>\n\n## 미해소\n- <남은 질문 또는 없음>\n"
                .to_string(),
        ),
        _ => None,
    }
}

fn render_review_round_form_body(
    role: &str,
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
    Ok(format!(
        "{scope_notice}{contract_notice}## must-fix\n{finding_id_notice}- <없음 또는 finding ID 나열({placeholder_id})·증거와 권고는 아래 블록>\n\n## 판정\n판정: <통과|반려> · finding <N>건(must-fix <N>건)\n\n{}",
        render_pm_review_block_skeleton(role, confirmation_ids, prefilled)?
    ))
}

fn render_developer_round_form_body(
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
    body.push_str("## DoD evidence\n- <완료 조건>: <충족 근거>\n\n## 민감도\n- <상수/가드 임시 변경 → red, 복원 → green 실측>\n");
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
fn dev_round_form_verify_rows(body: &str) -> Result<Option<Vec<(String, Vec<(String, String)>)>>, JsonDepthExceeded> {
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

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER_DEV: &str = "## 구현 보충 (developer · 2026-12-01)\n\n";

    #[test]
    fn untouched_developer_form_is_pending() {
        let body = render_developer_round_form_body(&[], Some("python3 -m pytest tests/ -q"));
        assert_eq!(text_is_pending("developer", &format!("{HEADER_DEV}{body}")), Ok(true));
        let filled = body.replace("<경로>", "src/a.rs");
        assert_eq!(text_is_pending("developer", &format!("{HEADER_DEV}{filled}")), Ok(false));
    }

    #[test]
    fn untouched_review_form_is_pending_with_prefill() {
        let ids = vec!["F-001".to_string()];
        let body = render_review_round_form_body("code-reviewer", &ids, Some("F-004")).unwrap();
        let text = format!("## 리뷰 (code-reviewer · 2026-12-01)\n\n{body}");
        assert_eq!(text_is_pending("code-reviewer", &text), Ok(true));
        assert_eq!(text_is_pending("code-reviewer", &text.replace("\"id\":\"F-004\"", "\"id\":\"F-005\",\"x\":1")), Ok(false));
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
        let developer = render_developer_round_form_body(&[], None);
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
        let review = render_review_round_form_body("code-reviewer", &ids, Some("F-004")).unwrap();
        assert_eq!(ticket_round_body_is_pending("code-reviewer", &body_with_commented_block(&review, 128)), Ok(true));
        assert_eq!(ticket_round_body_is_pending("code-reviewer", &body_with_commented_block(&review, 129)), Err(JsonDepthExceeded));
        // 깊이 초과가 아닌 형식 실패(깨진 JSON, 블록 둘)는 지금처럼 "빈 양식 아님" 이다.
        let broken = format!("{developer}\n<!--\n```pm-review-disposition-v1\n{{\"a\":}}\n```\n-->\n");
        assert_eq!(ticket_round_body_is_pending("developer", &broken), Ok(false));
        assert_eq!(ticket_round_body_is_pending("code-reviewer", &format!("{review}\n{}", render_pm_review_block_skeleton("code-reviewer", &ids, None).unwrap())), Ok(false));
        assert_eq!(JsonDepthExceeded.to_string(), "JSON 겹침 깊이가 128 을 넘는다");
    }
}
