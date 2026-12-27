//! 리뷰 라운드 왕복: 빈 양식 그리기 → 빈 양식 판정 → 판정 빈 양식 → 수락 목록 → verify 빈 양식 → 기계 확인 블록 읽기.
//!
//! Python 시험 13개(설계 표 9-3 의 왕복 몫)를 옮긴다. 파일을 쓰지 않는다 — Python 시험이 라운드 파일을 만들어 읽던
//! 자리(`load_rounds`)는 같은 빈 양식 판정(`text_is_pending`)으로 대기 칸을 채운다.

use pm_core::review::{
    render_pm_review_block_skeleton, CONFIRM_ROUND_FOCUS, CONFIRM_ROUND_ID_RULE, INTERNAL_REVIEW_ROLE, PM_REVIEW_BLOCK, PM_REVIEW_CONFIRMATION_BLOCK,
    PM_REVIEW_DISPOSITION_BLOCK, PM_REVIEW_VERIFY_BLOCK,
};
use pm_core::review_contract::{render_pm_review_disposition_template, render_pm_review_verify_template};
use pm_core::review_state::{parse_pm_review_accepted, pm_review_verify_template, pm_verified_evidence_problem};
use pm_core::review_verdict::round_verdict;
use pm_core::round_form::{render_round_form, render_ticket_growth_section_form, text_is_pending, ticket_round_body_is_pending};
use pm_core::round_rules::Round;
use pm_pycompat::pyjson::{dumps_str, loads, JValue};

/// 설계 근거를 푼 명세(설계 완료 선언과 설계 절).
const DESIGN_DONE_PREFIX: &str = "---\nid: T-XXXX\ndesign: done\n---\n## 설계\n- **경계 실측**: 기계 테스트 픽스처\n- **불변식**: 이 파일의 기준 밖\n- **표면 상한**: 픽스처 1건\n- **테스트 전략**: 정상·실패 경로\n\n";
const SEED_DATE: &str = "2026-08-17";
const ROLE_FIELD_PLACEHOLDER: &str = "<resolved|unresolved|regressed>";
const DECISION_PLACEHOLDER: &str = "<accepted|rejected>";

fn round(ordinal: u64, role: &str, text: &str, pending: bool) -> Round {
    Round { ordinal, role: role.into(), file_name: format!("{ordinal:02}-{role}.md"), text: text.into(), pending }
}

/// 판 1 finding 묶음(`test_pm_review_block_form.py::_review_payload`).
fn legacy_payload(ids: &[&str]) -> String {
    let findings: Vec<String> = ids
        .iter()
        .map(|id| {
            format!(
                "{{\"id\":\"{id}\",\"class\":\"implementation-defect\",\"severity\":\"must-fix\",\"authority\":\"[[T-0700]] §완료 조건\",\"evidence\":\"{id} probe\",\"recommendation\":\"{id} fix\",\"design_change\":false}}"
            )
        })
        .collect();
    format!("{{\"version\":1,\"findings\":[{}],\"confirmations\":[]}}", findings.join(","))
}

/// `test_pm_review_block_form.py::_reviewer_round_text`.
fn legacy_review_text(ids: &[&str]) -> String {
    format!(
        "## 리뷰 (code-reviewer · 2026-08-17)\n\n## must-fix\n- 구조화 finding 참조\n\n## should-fix\n- 없음\n\n## suggestion\n- 없음\n\n## 판정\n판정: 반려\n\n```{PM_REVIEW_BLOCK}\n{}\n```\n",
        legacy_payload(ids)
    )
}

/// 판 3 finding(`test_pm_review_verify.py::_finding`).
fn finding(id: &str) -> String {
    format!(
        "{{\"id\":\"{id}\",\"class\":\"implementation-defect\",\"severity\":\"must-fix\",\"authority\":\"[[T-0786]] §완료 조건\",\"evidence\":\"{id} probe\",\"recommendation\":\"{id} fix\",\"fix_contract\":{{\"location\":\"src/example.py:1\",\"failure\":\"{id} probe\",\"design\":\"{id} fix\",\"test\":\"{id} regression\",\"command\":\"python3 --version\",\"expected\":\"Python\"}},\"design_change\":false}}"
    )
}

/// `test_pm_review_verify.py::_reviewer_round_text` (finding 하나 이상, 반려).
fn review_text(ids: &[&str]) -> String {
    let must_fix: Vec<String> = ids.iter().map(|id| format!("- {id}")).collect();
    let findings: Vec<String> = ids.iter().map(|id| finding(id)).collect();
    format!(
        "## 리뷰 (code-reviewer · 2026-08-21)\n\n## must-fix\n{}\n\n## 판정\n판정: 반려\n\n```{PM_REVIEW_BLOCK}\n{{\"version\":3,\"findings\":[{}],\"confirmations\":[]}}\n```\n",
        must_fix.join("\n"),
        findings.join(",")
    )
}

/// `{"id", "decision", "reason", "scope", "prerequisite"}` 판정 행(`_decision`).
fn decision(id: &str, decision: &str, reason: String) -> String {
    let scope = if decision == "accepted" { format!("{id} 허용 범위") } else { String::new() };
    format!(
        "{{\"id\":\"{id}\",\"decision\":\"{decision}\",\"reason\":{},\"scope\":{},\"prerequisite\":\"\"}}",
        dumps_str(&reason),
        dumps_str(&scope)
    )
}

fn disposition_block(ordinal: u64, rows: &[String]) -> String {
    format!(
        "```{PM_REVIEW_DISPOSITION_BLOCK}\n{{\"version\":1,\"reviewer_ordinal\":{ordinal},\"dispositions\":[{}]}}\n```\n",
        rows.join(",")
    )
}

/// `test_pm_review_verify.py::_developer_round_text` + verify 행 하나(`echo hi` / `hi` / `bye`).
fn developer_text() -> String {
    format!(
        "## 구현 보충 (developer · 2026-08-21)\n\n## 변경 파일\n- `x.py`: fix\n\n## 신규 테스트\n- 1개\n\n## 회귀\n- 커맨드: `pytest`\n- 결과: 1 passed\n\n## DoD evidence\n- 완료: 됨\n\n## 민감도\n- N/A\n\n```{PM_REVIEW_VERIFY_BLOCK}\n{{\"version\":1,\"verifications\":[{{\"id\":\"F-001\",\"machine_verifiable\":true,\"command\":\"echo hi\",\"expected\":\"hi\",\"before\":\"bye\",\"reason\":\"\"}}]}}\n```\n"
    )
}

/// 리뷰 1(F-001 accepted) + developer 2(verify F-001) 한 쌍(`_basic_ticket`).
fn basic_ticket() -> (String, Vec<Round>) {
    let spec = disposition_block(1, &[decision("F-001", "accepted", "PM accepted 근거".into())]);
    (spec, vec![round(1, "code-reviewer", &review_text(&["F-001"]), false), round(2, "developer", &developer_text(), false)])
}

/// 글의 `kind` 블록 본문(첫 번째).
fn fence_body<'a>(text: &'a str, kind: &str) -> &'a str {
    let opening = format!("```{kind}\n");
    let after = text.split_once(opening.as_str()).expect("블록").1;
    after.split_once("\n```").expect("닫는 줄").0
}

fn form_text(role: &str, ticket_text: &str, previous: Option<(u64, &str)>) -> String {
    let ticket_text = if role == "developer" && !ticket_text.starts_with("---\n") {
        format!("{DESIGN_DONE_PREFIX}{ticket_text}")
    } else {
        ticket_text.to_string()
    };
    render_round_form(role, &ticket_text, SEED_DATE, previous, &[]).unwrap().text
}

/// 머리 줄과 빈 줄을 뺀 본문(`seed.partition("\n\n")[2]`).
fn body_of(seed: &str) -> &str {
    seed.split_once("\n\n").expect("머리 줄").1
}

/// `test_t0804_seed_only_round_output_stays_unknown` — 빈 양식 그대로인 라운드는 두 출처 모두 판정 불능이다.
#[test]
fn t0804_seed_only_round_output_stays_unknown() {
    let seed = render_round_form(INTERNAL_REVIEW_ROLE, "---\nid: T-0804\n---\n\n# T-0804 — x\n", "2026-01-02", None, &[]).unwrap();
    let verdict = round_verdict(&seed.text).unwrap();
    assert_eq!(verdict.outcome.verdict, None);
    assert_eq!(verdict.source, None);
}

/// `test_pending_seed_round_leaves_prep_surface_output_bytes_unchanged`(바꿔 옮김: 확인 대상 ID 단언은 옮기지 않는 함수라 뺐다).
#[test]
fn pending_seed_round_leaves_prep_surface_output_bytes_unchanged() {
    let first = round(1, "code-reviewer", &review_text(&["F-001"]), false);
    let previous_header = first.text.lines().next().unwrap();
    let body = render_ticket_growth_section_form("code-reviewer", "", Some((1, first.text.as_str())), &[]).unwrap().text;
    let pending = round(2, "code-reviewer", &format!("{previous_header}\n\n{body}"), true);
    assert_eq!(
        render_pm_review_disposition_template("", std::slice::from_ref(&first), None, None).unwrap(),
        render_pm_review_disposition_template("", &[first, pending], None, None).unwrap()
    );
}

/// `test_pm_verified_evidence_problem_ignores_a_pending_seed_round` — 빈 양식 라운드는 증거 판정을 막지 않는다.
#[test]
fn pm_verified_evidence_problem_ignores_a_pending_seed_round() {
    let first_text = review_text(&["F-001"]);
    let developer = developer_text();
    let previous_header = first_text.lines().next().unwrap();
    let third_text =
        format!("{previous_header}\n\n{}", render_ticket_growth_section_form("code-reviewer", "", Some((1, first_text.as_str())), &[]).unwrap().text);
    let confirmation = format!(
        "```{PM_REVIEW_CONFIRMATION_BLOCK}\n{{\"version\":1,\"round\":2,\"confirmations\":[{{\"id\":\"F-001\",\"status\":\"resolved\",\"command\":\"echo hi\",\"observed\":\"hi\"}}]}}\n```\n"
    );
    let spec = format!("{}{confirmation}", disposition_block(1, &[decision("F-001", "accepted", "PM accepted 근거".into())]));
    let loaded: Vec<Round> = [(1, "code-reviewer", first_text.as_str()), (2, "developer", developer.as_str()), (3, "code-reviewer", third_text.as_str())]
        .into_iter()
        .map(|(ordinal, role, text)| round(ordinal, role, text, text_is_pending(role, text).unwrap()))
        .collect();
    assert_eq!(loaded.iter().map(|item| item.pending).collect::<Vec<_>>(), [false, false, true]);
    assert_eq!(pm_verified_evidence_problem(&spec, &loaded, INTERNAL_REVIEW_ROLE, Some(1)).unwrap(), None);
}

/// `test_unedited_seed_is_malformed_review_output` — 빈 양식 그대로인 라운드가 판정 범위에 오르면 malformed 다.
#[test]
fn unedited_seed_is_malformed_review_output() {
    let seed = form_text("code-reviewer", "", None);
    let error = parse_pm_review_accepted("", &[round(1, "code-reviewer", &seed, false)]).unwrap_err();
    assert_eq!(error.code.as_str(), "malformed");
}

/// `test_seed_round_is_judged_pending_by_the_rounds_function`.
#[test]
fn seed_round_is_judged_pending_by_the_rounds_function() {
    for role in ["developer", "code-reviewer", "additional-reviewer"] {
        let seed = form_text(role, "", None);
        assert!(text_is_pending(role, &seed).unwrap(), "{role}");
        assert!(!text_is_pending(role, &format!("{seed}\n실산출\n")).unwrap(), "{role}");
    }
}

/// `test_pm_review_block_form.py::test_pending_judgment_reads_only_the_round_body` — 판정 입력은 라운드 본문 하나다.
#[test]
fn pending_judgment_reads_only_the_round_body() {
    let previous = legacy_review_text(&["F-003", "F-001"]);
    let prefilled = form_text("code-reviewer", "", Some((1, &previous)));
    assert!(prefilled.replace(' ', "").contains("\"id\":\"F-003\""));
    let body = prefilled.split_once('\n').unwrap().1.trim_start_matches('\n');
    assert!(ticket_round_body_is_pending("code-reviewer", body).unwrap());
    for text in [prefilled.clone(), form_text("code-reviewer", "", None)] {
        assert!(text_is_pending("code-reviewer", &text).unwrap());
    }
    let filled = prefilled.replace(ROLE_FIELD_PLACEHOLDER, "resolved");
    assert!(!text_is_pending("code-reviewer", &filled).unwrap());
}

/// `test_disposition_template_prefills_all_pending_ids_and_filled_block_passes`.
#[test]
fn disposition_template_prefills_all_pending_ids_and_filled_block_passes() {
    let reviewer = round(1, "code-reviewer", &legacy_review_text(&["F-002", "F-001"]), false);
    let rendered = render_pm_review_disposition_template("", std::slice::from_ref(&reviewer), None, None).unwrap();
    let payload = loads(fence_body(&rendered, PM_REVIEW_DISPOSITION_BLOCK)).unwrap();
    assert_eq!(payload.get("reviewer_ordinal").and_then(JValue::as_int), Some(1));
    let Some(JValue::Arr(rows)) = payload.get("dispositions") else { panic!("dispositions") };
    let ids: Vec<&str> = rows.iter().map(|row| row.get("id").and_then(JValue::as_str).unwrap()).collect();
    assert_eq!(ids, ["F-002", "F-001"]);
    for row in rows {
        let JValue::Obj(fields) = row else { panic!("행") };
        let keys: Vec<&str> = fields.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["id", "decision", "reason", "scope", "prerequisite"]);
    }
    let filled_rows: Vec<String> = ids.iter().map(|id| decision(id, "accepted", "PM 수락".into())).collect();
    let accepted = parse_pm_review_accepted(&disposition_block(1, &filled_rows), &[reviewer]).unwrap();
    assert_eq!(accepted.accepted.iter().map(|(finding, _)| finding.id.as_str()).collect::<Vec<_>>(), ["F-002", "F-001"]);
}

/// `test_disposition_template_preserves_existing_rows_and_replaces_partial_block` — 기존 행은 바이트 그대로 남는다.
#[test]
fn disposition_template_preserves_existing_rows_and_replaces_partial_block() {
    let reviewer = round(1, "code-reviewer", &legacy_review_text(&["F-001", "F-002"]), false);
    let existing = decision("F-001", "rejected", "F-001 rejected 근거".into());
    let rendered = render_pm_review_disposition_template(&disposition_block(1, std::slice::from_ref(&existing)), std::slice::from_ref(&reviewer), None, None).unwrap();
    let body = fence_body(&rendered, PM_REVIEW_DISPOSITION_BLOCK);
    let payload = loads(body).unwrap();
    let Some(JValue::Arr(rows)) = payload.get("dispositions") else { panic!("dispositions") };
    assert_eq!(rows[0], loads(&existing).unwrap());
    assert_eq!(
        rows[1],
        loads(&format!("{{\"id\":\"F-002\",\"decision\":\"{DECISION_PLACEHOLDER}\",\"reason\":\"\",\"scope\":\"\",\"prerequisite\":\"\"}}")).unwrap()
    );
    let replacement = disposition_block(1, &[existing, decision("F-002", "accepted", "F-002 수락".into())]);
    let accepted = parse_pm_review_accepted(&replacement, &[reviewer]).unwrap();
    assert_eq!(accepted.accepted.iter().map(|(finding, _)| finding.id.as_str()).collect::<Vec<_>>(), ["F-002"]);
}

/// verify 행 `key` 칸의 값(따옴표 글이든 맨 자리표시든)을 `raw_json` 으로 바꾼다(`_fill_verify_field`, 첫 자리만).
fn fill_verify_field(text: &str, key: &str, raw_json: &str) -> String {
    let marker = format!("\"{key}\":");
    let start = text.find(&marker).unwrap_or_else(|| panic!("{key} 자리를 찾을 수 없습니다")) + marker.len();
    let rest = &text[start..];
    let end = if let Some(quoted) = rest.strip_prefix('"') {
        let mut escaped = false;
        let mut close = None;
        for (index, ch) in quoted.char_indices() {
            match (escaped, ch) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => {
                    close = Some(index + 2);
                    break;
                }
                _ => {}
            }
        }
        close.expect("닫는 따옴표")
    } else {
        rest.find([',', '}']).expect("값 끝")
    };
    format!("{}{raw_json}{}", &text[..start], &rest[end..])
}

/// `test_pm_review_verify.py::test_pending_judgment_reads_only_the_round_body`(마지막 단언은 다른 명세로 다시 지은 빈 양식).
#[test]
fn verify_pending_judgment_reads_only_the_round_body() {
    let (spec, rounds) = basic_ticket();
    let seed = render_round_form("developer", &format!("{DESIGN_DONE_PREFIX}{spec}"), "2026-08-21", None, &rounds[..1]).unwrap();
    let body = body_of(&seed.text);
    assert!(ticket_round_body_is_pending("developer", body).unwrap());
    let mut filled = body.to_string();
    for (key, raw_json) in [("machine_verifiable", "true"), ("command", "\"echo hi\""), ("expected", "\"hi\""), ("before", "\"bye\""), ("reason", "\"\"")]
    {
        filled = fill_verify_field(&filled, key, raw_json);
    }
    assert_ne!(filled, body);
    assert!(!filled.split_once(&format!("```{PM_REVIEW_VERIFY_BLOCK}")).unwrap().1.contains('<'));
    assert!(!ticket_round_body_is_pending("developer", &filled).unwrap());
    let other_spec = format!("{DESIGN_DONE_PREFIX}다른 명세 본문\n{spec}");
    let rebuilt = render_ticket_growth_section_form("developer", &other_spec, None, &rounds[..1]).unwrap();
    assert!(ticket_round_body_is_pending("developer", &rebuilt.text).unwrap());
}

/// 확인 명령의 결과를 적은 뒤에 낸 리뷰도 읽는다. 지적의 상태는 순번이 뒤인 확인의 것이라, 늦게 적힌 앞 순번의 확인이 리뷰를 덮지 않는다. 지적을 낸 것보다 앞의
/// 구현을 가리키는 확인은 여전히 읽지 않고, 다음 확인은 그 리뷰보다 뒤여야 한다.
#[test]
fn a_recorded_check_and_a_later_review_are_read_in_order() {
    let (spec, mut rounds) = basic_ticket();
    let judged = |status: &str| review_text(&[]).replace("\"confirmations\":[]", &format!("\"confirmations\":[{{\"id\":\"F-001\",\"status\":\"{status}\",\"evidence\":\"봤다\"}}]"));
    let checked = |at: u64, status: &str, observed: &str| {
        format!("{spec}```{PM_REVIEW_CONFIRMATION_BLOCK}\n{{\"version\":1,\"round\":{at},\"confirmations\":[{{\"id\":\"F-001\",\"status\":\"{status}\",\"command\":\"echo hi\",\"observed\":\"{observed}\"}}]}}\n```\n")
    };
    for (check, observed, review, open) in [("unresolved", "bye", "resolved", false), ("resolved", "hi", "unresolved", true), ("resolved", "hi", "resolved", false)] {
        rounds.truncate(2);
        rounds.push(round(3, "code-reviewer", &judged(review), false));
        let read = parse_pm_review_accepted(&checked(2, check, observed), &rounds).unwrap();
        assert_eq!(!read.accepted.is_empty(), open, "{check} 뒤의 {review}");
        assert_eq!(read.confirmation_cursor, [("F-001".to_string(), 3)]);
    }
    let early = [round(1, "developer", &developer_text(), false), round(2, "code-reviewer", &review_text(&["F-001"]), false)];
    let spec = checked(1, "resolved", "hi").replace("\"reviewer_ordinal\":1", "\"reviewer_ordinal\":2");
    let error = parse_pm_review_accepted(&spec, &early).unwrap_err();
    assert!(error.message.contains("보다 뒤가 아닙니다"), "{}", error.message);
    assert_eq!(error.unreadable_place(), "티켓의 `pm-review-confirmation-v1` 블록");
}

/// `test_verify_template_output_reparses_through_the_confirmation_parser`.
#[test]
fn verify_template_output_reparses_through_the_confirmation_parser() {
    let (spec, rounds) = basic_ticket();
    let rendered = render_pm_review_verify_template(&pm_review_verify_template(&spec, &rounds, None).unwrap());
    let body = fence_body(&rendered, PM_REVIEW_CONFIRMATION_BLOCK);
    let payload = loads(body).unwrap();
    assert_eq!(payload.get("round").and_then(JValue::as_int), Some(2));
    let Some(JValue::Arr(rows)) = payload.get("confirmations") else { panic!("confirmations") };
    assert_eq!(rows[0].get("command").and_then(JValue::as_str), Some("echo hi"));
    let filled = body
        .replace(&format!("\"status\":\"{ROLE_FIELD_PLACEHOLDER}\""), "\"status\":\"resolved\"")
        .replace("\"observed\":\"<관측값>\"", "\"observed\":\"hi\"");
    let confirmed = format!("{spec}```{PM_REVIEW_CONFIRMATION_BLOCK}\n{filled}\n```\n");
    assert!(parse_pm_review_accepted(&confirmed, &rounds).unwrap().accepted.is_empty());
}

/// `test_confirmation_round_seed_scope_comment_survives_pending_round_trip`.
#[test]
fn confirmation_round_seed_scope_comment_survives_pending_round_trip() {
    let previous = review_text(&["F-001"]);
    let seed = render_round_form("code-reviewer", "", "2026-08-22", Some((1, previous.as_str())), &[]).unwrap();
    let body = body_of(&seed.text);
    assert!(body.starts_with(&format!("<!-- {CONFIRM_ROUND_FOCUS} {CONFIRM_ROUND_ID_RULE} -->\n\n")));
    assert!(ticket_round_body_is_pending("code-reviewer", body).unwrap());
    // 처음 보는 Reviewer 의 양식도 빈 양식이다.
    let first = seed.clone().for_first_look();
    assert!(body_of(&first.text).starts_with(&format!("<!-- {CONFIRM_ROUND_ID_RULE} -->\n\n")) && !first.text.contains(CONFIRM_ROUND_FOCUS));
    assert!(ticket_round_body_is_pending("code-reviewer", body_of(&first.text)).unwrap());
}

/// `test_review_seed_with_an_old_scope_comment_is_pending` — 빈 양식 판정은 주석 글을 맞대지 않는다.
#[test]
fn review_seed_with_an_old_scope_comment_is_pending() {
    let previous = review_text(&["F-001"]);
    let seed = render_round_form("code-reviewer", "", "2026-08-22", Some((1, previous.as_str())), &[]).unwrap();
    let body = body_of(&seed.text);
    let old_scope_rule = "이 라운드는 직전 must-fix의 해소 확인 전용이다 — 신규 탐색은 그 fix diff로 제한하고, 신규 발견은 `NEW`로만 분리해 보고한다.";
    let old_body = body.replace(&format!("{CONFIRM_ROUND_FOCUS} {CONFIRM_ROUND_ID_RULE}"), old_scope_rule);
    assert!(old_body != body && !old_body.contains(CONFIRM_ROUND_ID_RULE));
    assert!(ticket_round_body_is_pending("code-reviewer", body).unwrap());
    assert!(ticket_round_body_is_pending("code-reviewer", &old_body).unwrap());
}

/// `test_non_string_field_placeholders_are_zero_across_every_seeded_skeleton` — 비문자열 칸은 실제 형으로 그린다.
#[test]
fn non_string_field_placeholders_are_zero_across_every_seeded_skeleton() {
    let verify_seed = render_round_form("developer", &format!("{DESIGN_DONE_PREFIX}{}", basic_ticket().0), SEED_DATE, None, &basic_ticket().1[..1])
        .unwrap()
        .text;
    assert!(loads(fence_body(&verify_seed, PM_REVIEW_VERIFY_BLOCK)).is_err());

    let review_rendered = render_pm_review_block_skeleton("code-reviewer", &["F-NNN".to_string()], None).unwrap();
    let review_payload = loads(fence_body(&review_rendered, PM_REVIEW_BLOCK)).unwrap();
    let Some(JValue::Arr(findings)) = review_payload.get("findings") else { panic!("findings") };
    assert_eq!(findings[0].get("design_change"), Some(&JValue::Bool(false)));

    let first = round(1, "code-reviewer", &review_text(&["F-001"]), false);
    let disposition = render_pm_review_disposition_template("", std::slice::from_ref(&first), None, None).unwrap();
    let disposition_payload = loads(fence_body(&disposition, PM_REVIEW_DISPOSITION_BLOCK)).unwrap();
    assert!(matches!(disposition_payload.get("reviewer_ordinal"), Some(JValue::Int(_))));
    assert!(matches!(disposition_payload.get("version"), Some(JValue::Int(_))));

    let spec = disposition_block(1, &[decision("F-001", "accepted", "PM accepted 근거".into())]);
    let template = pm_review_verify_template(&spec, &[first, round(2, "developer", &developer_text(), false)], None).unwrap();
    let confirmation = render_pm_review_verify_template(&template);
    let confirmation_payload = loads(fence_body(&confirmation, PM_REVIEW_CONFIRMATION_BLOCK)).unwrap();
    assert!(matches!(confirmation_payload.get("round"), Some(JValue::Int(_))));
    assert!(matches!(confirmation_payload.get("version"), Some(JValue::Int(_))));
}

// ── 판정 빈 양식을 내지 않는 라운드(R4-10 이 더함, Python `test_pm_delegate_rounds.py` 의 왕복 몫) ──
// Python 은 board 에 라운드를 깔고 읽는다. 여기서는 라운드 값을 직접 만든다(돌려받기 검사를 거치지 않은 board 상태와 같은 입력).

/// 확인 행을 단 리뷰 라운드(finding `ids`, 확인 `confirmed`).
fn review_text_with(ids: &[&str], confirmed: &[&str]) -> String {
    let must_fix: Vec<String> = ids.iter().map(|id| format!("- {id}")).collect();
    let findings: Vec<String> = ids.iter().map(|id| finding(id)).collect();
    let confirmations: Vec<String> = confirmed.iter().map(|id| format!("{{\"id\":\"{id}\",\"status\":\"resolved\",\"evidence\":\"{id} 다시 잼\"}}")).collect();
    let listed = if must_fix.is_empty() { "- 없음".to_string() } else { must_fix.join("\n") };
    let verdict = if ids.is_empty() { "통과" } else { "반려" };
    format!(
        "## 리뷰 (code-reviewer · 2026-08-21)\n\n## must-fix\n{listed}\n\n## 판정\n판정: {verdict}\n\n```{PM_REVIEW_BLOCK}\n{{\"version\":3,\"findings\":[{}],\"confirmations\":[{}]}}\n```\n",
        findings.join(","),
        confirmations.join(",")
    )
}

fn refusal(spec: &str, rounds: &[Round], ordinal: u64) -> String {
    match render_pm_review_disposition_template(spec, rounds, Some(ordinal), None) {
        Err(error) => error.message().to_string(),
        Ok(text) => panic!("빈 양식을 냈다: {text}"),
    }
}

/// `test_disposition_template_emits_no_skeleton_for_a_redeclaring_round`, `test_disposition_template_emits_no_skeleton_when_every_finding_is_refused`
/// — 앞 라운드의 ID 를 다시 낸 라운드에는(일부·전부) 판정 빈 양식을 내지 않는다.
#[test]
fn redeclaring_round_gets_no_disposition_skeleton() {
    let first = round(1, INTERNAL_REVIEW_ROLE, &review_text_with(&["F-001"], &[]), false);
    for ids in [&["F-001", "F-002"][..], &["F-001"]] {
        let rounds = vec![first.clone(), round(2, INTERNAL_REVIEW_ROLE, &review_text_with(ids, &[]), false)];
        let message = refusal("", &rounds, 2);
        assert!(message.contains("판정 빈 양식을 내지 않습니다: F-001(티켓 전역 재선언)"), "{message}");
        assert!(!message.contains("F-002"), "{message}");
    }
}

/// `test_disposition_template_emits_no_skeleton_for_a_self_confirming_round` — 같은 라운드가 자기 finding 을 확인하면 빈 양식이 없고,
/// 판정 범위도 그 라운드를 malformed 로 막는다.
#[test]
fn self_confirming_round_gets_no_disposition_skeleton() {
    let rounds = vec![round(1, INTERNAL_REVIEW_ROLE, &review_text_with(&["F-001", "F-002"], &["F-001"]), false)];
    let message = refusal("", &rounds, 1);
    assert!(message.contains("판정 빈 양식을 내지 않습니다: F-001(같은 라운드 자기-확인)"), "{message}");
    assert!(!message.contains("F-002"), "{message}");
    assert!(parse_pm_review_accepted("", &rounds).is_err());
}

/// `test_disposition_template_skeleton_is_accepted_by_review_accepted`, `test_clean_confirmation_round_skeleton_is_still_accepted_by_review_accepted`
/// — 빈 양식대로 채운 판정은 수락 판정이 그대로 받고, 앞 ID 를 확인으로만 참조한 깨끗한 확인 라운드도 같다.
#[test]
fn filled_skeletons_are_accepted() {
    let first = round(1, INTERNAL_REVIEW_ROLE, &review_text_with(&["F-001", "F-002"], &[]), false);
    let rendered = render_pm_review_disposition_template("", std::slice::from_ref(&first), Some(1), None).unwrap();
    let filled = rendered.replace(DECISION_PLACEHOLDER, "accepted").replace("\"reason\":\"\"", "\"reason\":\"근거\"").replace("\"scope\":\"\"", "\"scope\":\"범위\"");
    let accepted = parse_pm_review_accepted(&filled, std::slice::from_ref(&first)).unwrap();
    let ids: Vec<&str> = accepted.accepted.iter().map(|(finding, _)| finding.id.as_str()).collect();
    assert_eq!(ids, ["F-001", "F-002"]);
    let rounds = vec![first, round(2, INTERNAL_REVIEW_ROLE, &review_text_with(&["F-003"], &["F-001"]), false)];
    let second = render_pm_review_disposition_template(&filled, &rounds, Some(2), None).unwrap();
    assert!(second.contains("F-003"), "{second}");
}

/// `test_the_two_refused_shapes_map_to_distinct_parser_branches` — 재선언과 자기 확인은 판정 범위의 서로 다른 malformed 갈래다.
#[test]
fn two_refused_shapes_are_distinct_branches() {
    let rounds = vec![
        round(1, INTERNAL_REVIEW_ROLE, &review_text_with(&["F-007"], &[]), false),
        round(2, INTERNAL_REVIEW_ROLE, &review_text_with(&["F-007"], &["F-007"]), false),
    ];
    let redeclared = parse_pm_review_accepted("", &rounds).unwrap_err().message;
    assert!(redeclared.contains("티켓 안 finding ID 재선언: F-007"), "{redeclared}");
    let own = vec![round(1, INTERNAL_REVIEW_ROLE, &review_text_with(&["F-008"], &["F-008"]), false)];
    let confirmed = parse_pm_review_accepted("", &own).unwrap_err().message;
    assert!(!confirmed.contains("재선언"), "{confirmed}");
    assert_ne!(redeclared, confirmed);
}
