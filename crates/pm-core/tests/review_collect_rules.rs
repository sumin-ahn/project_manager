//! 리뷰 회신 돌려받기 판정과 리뷰·수정 빈 양식 그리기의 규칙 시험(R4-10 이 받은 R4-08 본체 동작 시험 가운데 같은 역할 라운드 여럿을
//! 전제하는 것). Python 시험은 사용자 지정 라운드 수열로 같은 역할 라운드를 잇달아 열었다. Rust 판의 묶음은 고정 수열이라 그 모양을
//! 흐름으로 만들 수 없어, 같은 판정 함수에 라운드 값을 직접 넣는다(바꿔 옮김).

use pm_core::review::{INTERNAL_REVIEW_ROLE, PM_REVIEW_BLOCK, PM_REVIEW_DISPOSITION_BLOCK, PM_REVIEW_VERIFY_BLOCK};
use pm_core::review_contract::{pm_review_refused_line, render_pm_review_disposition_template, review_collect_problem};
use pm_core::review_state::{next_review_finding_id, pm_review_verify_template};
use pm_core::round_form::render_round_form;
use pm_core::round_rules::Round;

const DESIGN_DONE: &str = "---\nid: T-0001\ndesign: done\n---\n## 설계\n- **경계 실측**: 픽스처\n- **불변식**: 기준 밖\n- **표면 상한**: 1건\n- **테스트 전략**: 정상·실패\n\n";

fn round(ordinal: u64, role: &str, text: &str, pending: bool) -> Round {
    Round { ordinal, role: role.into(), file_name: format!("{ordinal:02}-{role}.md"), text: text.into(), pending }
}

fn finding(id: &str) -> String {
    format!(
        "{{\"id\":\"{id}\",\"class\":\"implementation-defect\",\"severity\":\"must-fix\",\"authority\":\"[[T-0805]]\",\"evidence\":\"{id} probe\",\"recommendation\":\"{id} fix\",\"fix_contract\":{{\"location\":\"src/example.py:1\",\"failure\":\"{id} probe\",\"design\":\"{id} fix\",\"test\":\"{id} regression\",\"command\":\"python3 --version\",\"expected\":\"Python\"}},\"design_change\":false}}"
    )
}

/// 지적 `ids`, 확인 `confirmed` 를 실은 리뷰 회신.
fn review(ids: &[&str], confirmed: &[&str]) -> String {
    let must: Vec<String> = ids.iter().map(|id| format!("- {id}")).collect();
    let findings: Vec<String> = ids.iter().map(|id| finding(id)).collect();
    let confirmations: Vec<String> = confirmed.iter().map(|id| format!("{{\"id\":\"{id}\",\"status\":\"resolved\",\"evidence\":\"{id} 다시 잼\"}}")).collect();
    let listed = if must.is_empty() { "- 없음".to_string() } else { must.join("\n") };
    let verdict = if ids.is_empty() { "통과" } else { "반려" };
    format!(
        "## 리뷰 (code-reviewer · 2026-12-15)\n\n## must-fix\n{listed}\n\n## 판정\n판정: {verdict}\n\n```{PM_REVIEW_BLOCK}\n{{\"version\":3,\"findings\":[{}],\"confirmations\":[{}]}}\n```\n",
        findings.join(","),
        confirmations.join(",")
    )
}

fn problem(reply: &str, rounds: &[Round]) -> Option<String> {
    review_collect_problem(reply, "", rounds, INTERNAL_REVIEW_ROLE).unwrap()
}

fn disposition(ordinal: u64, rows: &[(&str, &str)]) -> String {
    let rows: Vec<String> = rows
        .iter()
        .map(|(id, decision)| {
            let scope = if *decision == "accepted" { format!("{id} 범위") } else { String::new() };
            format!("{{\"id\":\"{id}\",\"decision\":\"{decision}\",\"reason\":\"PM 근거\",\"scope\":\"{scope}\",\"prerequisite\":\"\"}}")
        })
        .collect();
    format!("```{PM_REVIEW_DISPOSITION_BLOCK}\n{{\"version\":1,\"reviewer_ordinal\":{ordinal},\"dispositions\":[{}]}}\n```\n", rows.join(","))
}

/// 수정 라운드 산출 — verify 행 `(ID, 줄 JSON)`.
fn developer(rows: &[String]) -> String {
    format!(
        "## 구현 보충 (developer · 2026-12-15)\n\n## 변경 파일\n- 실산출\n\n```{PM_REVIEW_VERIFY_BLOCK}\n{{\"version\":1,\"verifications\":[{}]}}\n```\n",
        rows.join(",")
    )
}

fn machine(id: &str) -> String {
    format!("{{\"id\":\"{id}\",\"machine_verifiable\":true,\"command\":\"python3 --version\",\"expected\":\"Python\",\"before\":\"{id} 재현 실패\",\"reason\":\"\"}}")
}

fn gap(id: &str) -> String {
    format!("{{\"id\":\"{id}\",\"machine_verifiable\":false,\"command\":\"\",\"expected\":\"수정 방법 빈틈\",\"before\":\"\",\"reason\":\"prescription-gap\"}}")
}

/// 표시가 붙은 리뷰 라운드의 빈 양식 ID 는 선언이 아니다 — 다음 ID 계산과 재선언 판정에서 함께 빠져 그 번호를 다시 쓸 수 있다(Python
/// `test_an_abandoned_seed_gives_its_finding_id_back_to_the_next_round`).
#[test]
fn an_abandoned_seed_gives_its_finding_id_back() {
    let seed = render_round_form(INTERNAL_REVIEW_ROLE, "", "2026-12-15", None, &[], None).unwrap().text;
    assert!(seed.replace(' ', "").contains("\"id\":\"F-001\"") || seed.contains("F-NNN"), "{seed}");
    let marked = format!("{}{}\n", seed.replace("F-NNN", "F-001"), pm_review_refused_line(INTERNAL_REVIEW_ROLE));
    let rounds = vec![round(1, INTERNAL_REVIEW_ROLE, &marked, false), round(2, INTERNAL_REVIEW_ROLE, &review(&[], &[]), false)];
    assert_eq!(next_review_finding_id("", INTERNAL_REVIEW_ROLE, &rounds).unwrap(), "F-001");
    assert_eq!(problem(&review(&["F-001"], &[]), &rounds), None);
    // 표시가 없으면 같은 글의 ID 가 선언으로 남는다(전제 확인).
    let unmarked = vec![round(1, INTERNAL_REVIEW_ROLE, &review(&["F-001"], &[]), false), rounds[1].clone()];
    assert_eq!(next_review_finding_id("", INTERNAL_REVIEW_ROLE, &unmarked).unwrap(), "F-002");
    assert!(problem(&review(&["F-001"], &[]), &unmarked).unwrap().contains("finding ID 재선언: F-001"));
}

/// 확인 라운드가 앞 ID 를 `findings` 에 다시 실으면(확인과 함께든 혼자든) 돌려받지 않고, 규약대로 쓴 확인 라운드(앞 ID 는 확인,
/// 새 지적은 새 ID)와 확인 전용·지적 0건 회신은 지난다(Python `test_redeclared_prior_finding_id_is_refused_at_collect`,
/// `test_confirmation_round_referencing_prior_ids_still_lands`, `test_confirmation_only_and_finding_zero_rounds_pass_the_check`).
#[test]
fn redeclared_ids_are_refused_and_clean_confirmations_pass() {
    let first = vec![round(1, INTERNAL_REVIEW_ROLE, &review(&["F-007"], &[]), false)];
    let both = problem(&review(&["F-007"], &["F-007"]), &first).unwrap();
    assert!(both.contains("F-007"), "{both}");
    assert!(problem(&review(&["F-007"], &[]), &first).unwrap().contains("finding ID 재선언: F-007"));
    assert_eq!(problem(&review(&["F-008"], &["F-007"]), &first), None);
    assert_eq!(problem(&review(&[], &["F-007"]), &first), None);
    assert_eq!(problem(&review(&[], &[]), &first), None);
}

/// 선행 선언이 없는 첫 리뷰 라운드의 자기 확인은 거절이고, 자기 확인이 아닌 확인도 대상이 없어 거절이다(Python
/// `test_first_review_round_confirming_its_own_finding_is_refused_at_collect`).
#[test]
fn first_review_round_cannot_confirm_anything() {
    let own = problem(&review(&["F-001", "F-002"], &["F-001", "F-002"]), &[]).unwrap();
    assert!(own.contains("F-001, F-002"), "{own}");
    let absent = problem(&review(&["F-001"], &["F-050"]), &[]).unwrap();
    assert!(absent.contains("confirmation 대상 finding 부재: F-050"), "{absent}");
}

/// 확인 대상 ID 는 같은 역할의 직전 라운드 파일에서 온다 — 자리표시로 낮추지 않는다(Python
/// `test_review_seed_prefills_confirmations_from_previous_round_file`).
#[test]
fn review_seed_prefills_confirmations_from_the_previous_round() {
    let previous = review(&["F-042"], &[]);
    let rounds = vec![round(1, INTERNAL_REVIEW_ROLE, &previous, false)];
    let seed = render_round_form(INTERNAL_REVIEW_ROLE, "", "2026-12-15", Some((1, previous.as_str())), &rounds, None).unwrap().text;
    let block = seed.split(&format!("```{PM_REVIEW_BLOCK}")).nth(1).unwrap().replace(' ', "");
    assert!(block.contains("{\"id\":\"F-042\",\"status\":\"<"), "{block}");
    assert!(!block.contains("\"confirmations\":[{\"id\":\"F-NNN\""), "{block}");
}

/// 미판정 안내는 그 채널의 최신 순번이 아니라 실제로 미판정인 순번을 싣는다 — 최신 순번(판정됨)으로는 판정 빈 양식이 막히고 안내한
/// 순번으로는 나온다(Python `test_pending_prepare_guidance_names_the_real_ordinal_and_channel` 의 판정 몫. 실제 티켓 번호로 바꾸는 몫은
/// `delegate_copy_review.rs::prepare_developer_refuses_until_the_pm_judgment_is_written`).
#[test]
fn pending_guidance_names_the_unjudged_ordinal() {
    let rounds = vec![round(1, INTERNAL_REVIEW_ROLE, &review(&["F-001"], &[]), false), round(2, INTERNAL_REVIEW_ROLE, &review(&["F-002"], &[]), false)];
    let spec = format!("{DESIGN_DONE}{}", disposition(2, &[("F-002", "rejected")]));
    let Err(error) = render_round_form("developer", &spec, "2026-12-15", None, &rounds, None) else { panic!("빈 양식을 냈다") };
    let message = format!("{error:?}");
    assert!(message.contains("[pending]") && message.contains("--ordinal 1") && message.contains("--reviewer-role code-reviewer"), "{message}");
    assert!(!message.contains("--ordinal 2"), "{message}");
    let latest = render_pm_review_disposition_template(&spec, &rounds, Some(2), Some(INTERNAL_REVIEW_ROLE)).unwrap_err().message().to_string();
    assert!(latest.contains("미판정 finding이 없습니다"), "{latest}");
    assert!(render_pm_review_disposition_template(&spec, &rounds, Some(1), Some(INTERNAL_REVIEW_ROLE)).unwrap().contains("F-001"));
}

/// 앞 라운드가 빈틈 보고(F-001)와 기계 선언(F-002)을 낸 뒤, 다음 라운드가 F-002 만 채우고 F-001 을 자리표시로 두면 그 자리표시가 앞
/// 빈틈 보고를 덮어 F-001 이 태만으로 남고 F-002 는 이번 라운드 선언으로 오른다(Python
/// `test_unfilled_seed_row_in_a_produced_round_buries_the_earlier_gap_declaration`).
#[test]
fn unfilled_seed_row_buries_the_earlier_gap_declaration() {
    let spec = format!("{DESIGN_DONE}{}", disposition(1, &[("F-001", "accepted"), ("F-002", "accepted")]));
    let unfilled = "{\"id\":\"F-001\",\"machine_verifiable\":<true|false>,\"command\":\"python3 --version\",\"expected\":\"Python\",\"before\":\"\",\"reason\":\"\"}".to_string();
    let rounds = vec![
        round(1, INTERNAL_REVIEW_ROLE, &review(&["F-001", "F-002"], &[]), false),
        round(2, "developer", &developer(&[gap("F-001"), machine("F-002")]), false),
        round(3, "developer", &developer(&[unfilled, machine("F-002")]), false),
    ];
    let template = pm_review_verify_template(&spec, &rounds, None).unwrap();
    assert_eq!(template.missing, ["F-001"]);
    assert!(template.gap.is_empty());
    assert_eq!(template.machine_rows.iter().map(|(source, _)| *source).collect::<Vec<_>>(), [3]);
}
