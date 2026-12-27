//! 리뷰 라운드 판정의 두 출처(산문 판정, `pm-review-v1` 블록) 결합 규칙 (T-1160 R9-04, Python
//! `test_pm_delegate.py` 의 T-0804 묶음). 라운드 글은 실제 리뷰 라운드 꼴을 줄여 시험 안에서 짓는다.

use pm_core::review::INTERNAL_REVIEW_ROLE;
use pm_core::review_state::review_completion_problem;
use pm_core::review_verdict::{
    block_assessment, reply_assessment, round_verdict, DiagnosticCode, ReplyOutcome, VerdictSource,
};
use pm_core::round_rules::Round;

const UNKNOWN: ReplyOutcome = ReplyOutcome { verdict: None, must_fix_items: None };

fn finding(id: &str, severity: Option<&str>) -> String {
    let severity = severity.map(|s| format!(",\"severity\":\"{s}\"")).unwrap_or_default();
    format!(
        "{{\"id\":\"{id}\",\"class\":\"implementation-defect\"{severity},\"authority\":\"명세\",\"evidence\":\"근거 {id}\",\"recommendation\":\"권고 {id}\",\"design_change\":false}}"
    )
}

fn block(findings: &[String], confirmations: &[(&str, &str)]) -> String {
    versioned_block(2, findings, confirmations)
}

/// 판 1 블록은 severity 없는 finding 을 싣는다(전환기 산출).
fn versioned_block(version: u8, findings: &[String], confirmations: &[(&str, &str)]) -> String {
    let confirmations: Vec<String> = confirmations
        .iter()
        .map(|(id, status)| format!("{{\"id\":\"{id}\",\"status\":\"{status}\",\"evidence\":\"확인 {id}\"}}"))
        .collect();
    format!(
        "```pm-review-v1\n{{\"version\":{version},\"findings\":[{}],\"confirmations\":[{}]}}\n```\n",
        findings.join(","),
        confirmations.join(",")
    )
}

fn round(must_fix_lines: &[&str], verdict_line: Option<&str>, block_text: &str) -> String {
    let mut text = String::from("# 리뷰\n\n## must-fix\n");
    for line in must_fix_lines {
        text.push_str(line);
        text.push('\n');
    }
    text.push('\n');
    if let Some(line) = verdict_line {
        text.push_str(line);
        text.push_str("\n\n");
    }
    text.push_str(block_text);
    text
}

fn completion_problem(text: &str) -> Option<String> {
    let review = Round {
        ordinal: 3,
        role: INTERNAL_REVIEW_ROLE.to_string(),
        file_name: format!("03-{INTERNAL_REVIEW_ROLE}.md"),
        text: text.to_string(),
        pending: false,
    };
    review_completion_problem("---\nid: T-0804\n---\n# T-0804\n", &[review]).expect("완료 판정")
}

fn reject_both_sources() -> String {
    round(
        &["- F-001 — 고칠 것"],
        Some("판정: 반려 · finding 2건(must-fix 1건)"),
        &block(&[finding("F-001", Some("must-fix")), finding("F-002", Some("suggestion"))], &[]),
    )
}

fn pass_both_sources() -> String {
    round(&["- 없음"], Some("판정: 통과 · finding 0건(must-fix 0건)"), &block(&[], &[]))
}

#[test]
fn t0804_reject_is_recognised_from_block_alone() {
    let text = round(&["- F-001 — 고칠 것"], None, &block(&[finding("F-001", Some("must-fix"))], &[]));
    assert_eq!(reply_assessment(&text).outcome.verdict, None);
    let verdict = round_verdict(&text).unwrap();
    assert_eq!(verdict.outcome.verdict, Some(1));
    assert_eq!(verdict.outcome.must_fix_items.as_ref().map(Vec::len), Some(1));
    assert_eq!(verdict.source, Some(VerdictSource::Block));
    assert_eq!(verdict.diagnostic, None);
    // 같은 반려는 두 출처가 함께 있어도 블록이 세운다.
    let both = round_verdict(&reject_both_sources()).unwrap();
    assert_eq!((both.outcome.verdict, both.source), (Some(1), Some(VerdictSource::Block)));
}

#[test]
fn t0804_confirmation_only_round_counts_unresolved_confirmations() {
    let text = round(
        &["- F-007 — 퇴행"],
        Some("판정: 반려 · finding 1건(must-fix 1건)"),
        &block(&[], &[("F-007", "regressed"), ("F-001", "resolved")]),
    );
    let block_side = block_assessment(&text).unwrap().outcome;
    assert_eq!(block_side.verdict, Some(1));
    let items = block_side.must_fix_items.expect("항목");
    assert_eq!(items.len(), 1);
    assert!(items[0].starts_with("F-007("), "{items:?}");
    let verdict = round_verdict(&text).unwrap();
    assert_eq!((verdict.outcome.verdict, verdict.outcome.must_fix_items.map(|i| i.len())), (Some(1), Some(1)));
    assert_eq!(verdict.source, Some(VerdictSource::Block));
}

#[test]
fn t0804_severity_unspecified_block_is_unusable_not_zero_pass() {
    let text = round(&["- 없음"], Some("판정: 통과"), &versioned_block(1, &[finding("F-001", None), finding("F-002", None)], &[]));
    let block_side = block_assessment(&text).unwrap();
    assert_eq!(block_side.outcome, UNKNOWN);
    let diagnostic = block_side.diagnostic.expect("블록 진단");
    assert_eq!(diagnostic.code, DiagnosticCode::BlockSourceUnusable);
    assert!(diagnostic.reason.contains("미기재"), "{}", diagnostic.reason);
    assert_eq!(reply_assessment(&text).outcome, ReplyOutcome { verdict: Some(0), must_fix_items: Some(Vec::new()) });
    // 산문만 통과인 값을 판정하지 않는다.
    let verdict = round_verdict(&text).unwrap();
    assert_eq!(verdict.outcome, UNKNOWN);
    assert_eq!(verdict.source, None);
    assert_eq!(verdict.diagnostic.map(|d| d.code), Some(DiagnosticCode::BlockSourceUnusable));
    assert!(completion_problem(&text).is_some());
}

#[test]
fn t0804_source_conflict_judges_neither_and_names_both_sources() {
    let cases = [
        (
            round(&["- 없음"], Some("판정: 통과 · finding 0건(must-fix 0건)"), &block(&[finding("F-001", Some("must-fix"))], &[])),
            "판정: 반려(must-fix 1건)",
            "판정: 통과(must-fix 0건)",
        ),
        (
            round(&["- F-001 — 남은 미해소"], Some("판정: 반려 · finding 1건(must-fix 1건)"), &block(&[], &[])),
            "판정: 통과(must-fix 0건)",
            "판정: 반려(must-fix 1건)",
        ),
    ];
    for (text, block_label, reply_label) in cases {
        let verdict = round_verdict(&text).unwrap();
        assert_eq!(verdict.outcome, UNKNOWN);
        assert_eq!(verdict.source, None);
        assert_eq!(
            verdict.conflict,
            Some([(VerdictSource::Block, block_label.to_string()), (VerdictSource::Reply, reply_label.to_string())])
        );
        let diagnostic = verdict.diagnostic.expect("상충 진단");
        assert_eq!(diagnostic.code, DiagnosticCode::BlockReplyVerdictConflict);
        assert!(diagnostic.reason.contains(block_label) && diagnostic.reason.contains(reply_label));
        assert!(!diagnostic.repair.contains("재리뷰 시"));
        assert!(completion_problem(&text).is_some());
    }
    // 두 출처가 같은 통과면 판정이 서고 완료 판정을 막지 않는다.
    let agreed = pass_both_sources();
    assert_eq!(round_verdict(&agreed).unwrap().source, Some(VerdictSource::Block));
    assert_eq!(completion_problem(&agreed), None);
}

#[test]
fn t0804_both_sources_unusable_offers_rereview_last() {
    let without_prose = reject_both_sources().lines().filter(|l| !l.starts_with("판정:")).collect::<Vec<_>>().join("\n") + "\n";
    let block_absent = without_prose.split("```pm-review-v1").next().unwrap().to_string();
    let block_corrupt = without_prose.replacen("{\"version\":2", "{\"version\":2,,", 1);
    for (text, block_reason) in
        [(block_absent, "block이 정확히 하나여야 합니다(발견 0건)"), (block_corrupt, "JSON 파싱 실패")]
    {
        let verdict = round_verdict(&text).unwrap();
        assert_eq!(verdict.outcome.verdict, None);
        assert_eq!(verdict.source, None);
        let diagnostic = verdict.diagnostic.expect("불능 진단");
        assert_eq!(diagnostic.code, DiagnosticCode::MissingVerdictWord);
        assert!(diagnostic.reason.contains(block_reason), "{}", diagnostic.reason);
        let paid = diagnostic.repair.find("유료 호출").expect("유료 호출 표기");
        let rereview = diagnostic.repair.find("재리뷰 시").expect("재리뷰 안내");
        assert!(paid < rereview, "{}", diagnostic.repair);
        assert!(diagnostic.repair.contains("`pm board review resolve --cluster <묶음>`") && !diagnostic.repair.contains("--confirm-fix"));
        assert!(completion_problem(&text).is_some());
    }
}

#[test]
fn t0804_count_and_items_come_from_the_source_that_stood() {
    let findings: Vec<String> = ["F-001", "F-002", "F-003", "F-004"].iter().map(|id| finding(id, Some("must-fix"))).collect();
    let text = round(
        &["- F-001 · F-002 · F-003 · F-004 (증거와 권고는 아래 블록)"],
        Some("판정: 반려 · finding 4건(must-fix 4건)"),
        &block(&findings, &[]),
    );
    assert_eq!(reply_assessment(&text).outcome.must_fix_items.map(|i| i.len()), Some(1));
    assert_eq!(block_assessment(&text).unwrap().outcome.must_fix_items.map(|i| i.len()), Some(4));
    let verdict = round_verdict(&text).unwrap();
    assert_eq!(verdict.source, Some(VerdictSource::Block));
    let ids: Vec<String> = verdict
        .outcome
        .must_fix_items
        .expect("항목")
        .iter()
        .map(|item| item.split(" — ").next().unwrap_or_default().to_string())
        .collect();
    assert_eq!(ids, ["F-001", "F-002", "F-003", "F-004"]);
}
