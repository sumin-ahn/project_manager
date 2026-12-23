//! 티켓 설계 단계 판정 (Python `domain/design_rules.py`): `design:` 값 정규화, `## 설계` 절 네 항목 충전 판정,
//! developer 라운드 준비 전 설계 근거 판정.

use crate::markdown_text::{section_text, strip_code};
use crate::round_rules::Round;
use crate::ticket_rules::parse_ticket_text;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::sync::OnceLock;

pub const DESIGN_REQUIRED: &str = "required";
pub const DESIGN_DONE: &str = "done";
pub const DESIGN_NA: &str = "n/a";
pub const DESIGN_INVALID: &str = "invalid";
/// 사람이 보는 글의 값 형식.
pub const DESIGN_VALUE_FORMS: &str = "required | done | n/a";
/// 자동 `required` 판정의 유일한 입력.
pub const DESIGN_REQUIRED_ESTIMATE: &str = "large";

const DESIGN_SECTION: &str = "## 설계";

/// 설계 절 항목의 뼈대 문장(`_DESIGN_PLACEHOLDERS`).
const DESIGN_PLACEHOLDERS: [&str; 4] = [
    "무엇으로 실측했는지",
    "지켜야 하는 성질을 문장으로",
    "무한 표면이면 설계를 기각하고 범위를 좁힌다",
    "불변식을 고정할 케이스 (경계값·실패 경로)",
];

/// 항목 이름(`_DESIGN_PLACEHOLDER_LABELS`, 뼈대 문장과 같은 순서).
const DESIGN_PLACEHOLDER_LABELS: [&str; 4] = ["경계 실측", "불변식", "표면 상한", "테스트 전략"];

/// 이 실행 파일의 판정 글 꼬리(`_DESIGN_EVIDENCE_FIX`).
fn design_evidence_fix() -> String {
    format!(
        "해소: (1) architect 라운드 돌려받기(빈 양식 그대로면 근거 아님) · (2) `design: {DESIGN_DONE}` + `{DESIGN_SECTION}` 절 4항목({}) 충전",
        DESIGN_PLACEHOLDER_LABELS.join("·")
    )
}

/// `_design_state` — 없음·빈 값은 `n/a`, 세 값은 소문자로, 그 밖은 `invalid`.
pub fn design_state(design: &Value) -> &'static str {
    if *design == Value::Null {
        return DESIGN_NA;
    }
    let text = py_str(design);
    let text = py_strip(&text);
    if text.is_empty() {
        return DESIGN_NA;
    }
    match text.to_lowercase().as_str() {
        "required" => DESIGN_REQUIRED,
        "done" => DESIGN_DONE,
        "n/a" => DESIGN_NA,
        _ => DESIGN_INVALID,
    }
}

fn label_patterns() -> &'static [(&'static str, Regex); 4] {
    static RES: OnceLock<[(&'static str, Regex); 4]> = OnceLock::new();
    RES.get_or_init(|| {
        // 문자 종류 `\s` 는 regex crate 의 뜻이다(공통 규칙. Python `\s` 와 달리 U+001C~U+001F 는 공백이 아니다).
        DESIGN_PLACEHOLDER_LABELS.map(|label| {
            let pattern = format!(r"^\s*[-*+]\s*\**\s*{}\s*\**\s*[:：](?P<value>.*)$", regex::escape(label));
            (label, Regex::new(&pattern).expect("설계 항목 정규식"))
        })
    })
}

/// `_design_item_values` — (항목 이름, 값) 을 처음 나온 순서로. 값은 그 줄의 나머지와 다음 항목 줄 직전까지의 줄이다.
pub fn design_item_values(section: &str) -> Vec<(String, String)> {
    let mut values: Vec<(&str, Vec<String>)> = Vec::new();
    let mut current: Option<usize> = None;
    for line in py_splitlines(section, false) {
        let matched = label_patterns().iter().find_map(|(label, re)| re.captures(line).map(|caps| (*label, caps)));
        if let Some((label, caps)) = matched {
            let index = match values.iter().position(|(name, _)| *name == label) {
                Some(index) => index,
                None => {
                    values.push((label, Vec::new()));
                    values.len() - 1
                }
            };
            values[index].1.push(caps["value"].to_string());
            current = Some(index);
            continue;
        }
        if let Some(index) = current {
            values[index].1.push(line.to_string());
        }
    }
    values.into_iter().map(|(label, lines)| (label.to_string(), py_strip(&lines.join("\n")).to_string())).collect()
}

/// `_design_section_gaps` — `## 설계` 절의 미충전 지점 이름. 절이 없으면 절 이름 하나.
pub fn design_section_gaps(body: &str) -> Vec<String> {
    let Some(section) = section_text(body, DESIGN_SECTION, true) else {
        return vec![format!("{DESIGN_SECTION} 절 부재")];
    };
    let prose = strip_code(&section);
    let values = design_item_values(&prose);
    let mut gaps = Vec::new();
    for (token, label) in DESIGN_PLACEHOLDERS.iter().zip(DESIGN_PLACEHOLDER_LABELS) {
        match values.iter().find(|(name, _)| name == label) {
            None => gaps.push(format!("{label} 항목 부재")),
            Some((_, value)) if value.is_empty() => gaps.push(format!("{label} 값 없음")),
            Some(_) if prose.contains(token) => gaps.push(label.to_string()),
            Some(_) => {}
        }
    }
    gaps
}

/// `_design_issues` — 0 또는 1건(kind `design-pending`).
pub fn design_issues(tid: &str, body: &str, design: &Value) -> Vec<(String, String, String)> {
    let state = design_state(design);
    let issue = |text: String| vec![(tid.to_string(), "design-pending".to_string(), text)];
    if state == DESIGN_INVALID {
        return issue(format!("design 값 인식 불가: {} — {DESIGN_VALUE_FORMS} 중 하나", py_repr_str(&py_str(design))));
    }
    if state != DESIGN_REQUIRED && state != DESIGN_DONE {
        return Vec::new();
    }
    let gaps = design_section_gaps(body);
    if state == DESIGN_DONE {
        if gaps.is_empty() {
            return Vec::new();
        }
        return issue(format!("design: {DESIGN_DONE} 인데 설계 절 미충전({}) — 필드값과 절 내용이 어긋남", gaps.join(" · ")));
    }
    let unfilled = if gaps.is_empty() { String::new() } else { format!("설계 절 미충전({}) · ", gaps.join(" · ")) };
    issue(format!("design: {DESIGN_REQUIRED} — {unfilled}설계 절 완성 후 `design: {DESIGN_DONE}` 으로 승격"))
}

/// `design_evidence_problem` — developer 라운드 준비 직전 설계 근거 판정. 통과면 None, 아니면 거부 사유 한 줄. 머리말이 매핑이
/// 아니면 설계 근거를 판정할 수 없어 거부한다.
pub fn design_evidence_problem(tid: &str, ticket_text: &str, rounds: &[Round]) -> Option<String> {
    let fix = design_evidence_fix();
    let (fm, body) = match parse_ticket_text(ticket_text, "<티켓 명세>") {
        Ok(parsed) => parsed,
        Err(error) => {
            return Some(format!(
                "developer 라운드 준비 거부 — 명세 파싱 실패로 설계 근거를 판정할 수 없음: {error} — {fix}"
            ))
        }
    };
    if !matches!(fm, Value::Map(_)) {
        return Some(format!(
            "developer 라운드 준비 거부 — 명세 머리말이 매핑이 아니라 설계 근거를 판정할 수 없음 ({}) — {fix}",
            fm.type_name()
        ));
    }
    let design = fm.get("design").cloned().unwrap_or(Value::Null);
    let state = design_state(&design);
    if state == DESIGN_INVALID {
        return Some(format!(
            "developer 라운드 준비 거부 — design 값 인식 불가: {} — {fix}",
            py_repr_str(&py_str(&design))
        ));
    }
    if state == DESIGN_NA || rounds.iter().any(|round| round.role == "architect" && !round.pending) {
        return None;
    }
    if state == DESIGN_DONE {
        let issues = design_issues(tid, &body, &design);
        let (_, _, text) = issues.first()?;
        return Some(format!("developer 라운드 준비 거부 — {text} — {fix}"));
    }
    Some(format!(
        "developer 라운드 준비 거부 — architect 라운드 선행도 design 완료 선언도 없음(design: {state}) — {fix}"
    ))
}

/// `_design_estimate_advisory` — `estimate=large` 인데 설계 비대상이면 재유도 한 줄.
pub fn design_estimate_advisory(tid: &str, estimate: &Value, design: &Value) -> Vec<(String, String, String)> {
    let estimate = if estimate.truthy() { py_str(estimate) } else { String::new() };
    if py_strip(&estimate).to_lowercase() != DESIGN_REQUIRED_ESTIMATE {
        return Vec::new();
    }
    if design_state(design) != DESIGN_NA {
        return Vec::new();
    }
    vec![(
        tid.to_string(),
        "design-estimate".to_string(),
        format!(
            "estimate={DESIGN_REQUIRED_ESTIMATE} 인데 design: {DESIGN_NA} — 발행 후 estimate 를 올린 티켓은 자동 required 를 못 받는다. 설계 대상이면 `design: {DESIGN_REQUIRED}` 로 판정을 남겨라"
        ),
    )]
}

/// `_resolve_design` — 명시값 우선, 없으면 estimate=large 는 required, 그 밖은 n/a.
pub fn resolve_design(explicit: Option<&str>, estimate: Option<&str>) -> String {
    if let Some(explicit) = explicit.map(py_strip).filter(|text| !text.is_empty()) {
        return explicit.to_string();
    }
    let estimate = estimate.unwrap_or("");
    (if estimate == DESIGN_REQUIRED_ESTIMATE { DESIGN_REQUIRED } else { DESIGN_NA }).to_string()
}

/// `_validate_design` — `--design` 입력 sanity. 문제면 사유, 정상이면 None.
pub fn validate_design(design: &str) -> Option<String> {
    (design_state(&Value::Str(design.to_string())) == DESIGN_INVALID).then(|| {
        format!(
            "design 값 인식 불가: {} — {DESIGN_VALUE_FORMS} 중 하나(면제 경로는 없다 — 설계 절을 채우고 done 으로 올린다)",
            py_repr_str(design)
        )
    })
}

#[cfg(test)]
mod tests {
    //! Python `test_ticket_design_stage.py` 의 설계 규칙 시험(이름 그대로, 매개변수는 루프). 앞 티켓이 옮긴 함수의 시험을 이 티켓이 옮긴다.
    use super::*;

    const DESIGN_FILLED: &str = "## 설계\n- **경계 실측**: `pm board new --design bogus` 실행 → rc=1 · `[중단]` 메시지 확인.\n- **불변식**: 필드 부재 티켓의 claim 은 어떤 본문에서도 rc=0 이다.\n- **표면 상한**: 입력은 frontmatter 문자열 하나 — 상태 5종으로 유한.\n- **테스트 전략**: 4상태 × (절 충전·미충전) 을 claim rc 로 고정.\n\n";

    /// 출하 템플릿 원본(Python 시험과 같이 뼈대 문장을 시험이 복제하지 않는다).
    fn template_text() -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.project_manager/wiki/tickets/_template.md");
        std::fs::read_to_string(path).unwrap()
    }

    /// 템플릿의 머리말(앞 `---` 뒤부터 닫는 `---` 앞까지)과 본문(Python `load_ticket` 의 나눔).
    fn template_parts() -> (String, String) {
        let text = template_text();
        let rest = text.strip_prefix("---\n").unwrap();
        let end = rest.find("\n---\n").unwrap();
        (rest[..end].to_string(), rest[end + "\n---\n".len()..].to_string())
    }

    /// 템플릿 본문의 `## 설계` 절(다음 `## ` 앞까지).
    fn skeleton() -> String {
        let text = template_parts().1;
        let start = text.find(DESIGN_SECTION).unwrap();
        let rest = text[start + DESIGN_SECTION.len()..].find("\n## ").map(|i| start + DESIGN_SECTION.len() + i);
        match rest {
            Some(end) => text[start..=end].to_string(),
            None => text[start..].to_string(),
        }
    }

    fn body(design_section: &str) -> String {
        format!(
            "# T-0001 — 실 제목\n\n## 목표\n티켓 라이프사이클에 설계 단계를 신설한다.\n\n## 인터페이스\n`design:` frontmatter 필드 + claim 검사.\n\n## 결정\nestimate=large 만 자동 required · 그 외 n/a.\n\n{design_section}## 완료 조건 (Definition of Done)\n- [ ] 검사 + 단위 테스트\n\n## 참고\n- 근거 사례 T-0587 부검\n\n## 메모\n"
        )
    }

    fn v(text: &str) -> Value {
        Value::Str(text.into())
    }

    fn opt(text: Option<&str>) -> Value {
        text.map_or(Value::Null, v)
    }

    /// 줄 머리의 단위 구분 글자(U+001F)는 regex crate `\s` 가 아니어서 그 줄은 항목 줄이 아니다(다른 동작 16).
    #[test]
    fn unit_separator_at_line_head_is_not_an_item_line() {
        assert_eq!(design_item_values("\x1f- 경계 실측: 값"), Vec::<(String, String)>::new());
        assert_eq!(design_item_values(" - 경계 실측: 값\x1f"), [("경계 실측".to_string(), "값".to_string())]);
    }

    #[test]
    fn design_state_normalizes_three_forms() {
        for (value, want) in [("required", DESIGN_REQUIRED), ("done", DESIGN_DONE), ("n/a", DESIGN_NA), ("  Required  ", DESIGN_REQUIRED), ("N/A", DESIGN_NA)] {
            assert_eq!(design_state(&v(value)), want, "{value}");
        }
    }

    #[test]
    fn design_state_missing_field_is_na() {
        for value in [Value::Null, v(""), v("   ")] {
            assert_eq!(design_state(&value), DESIGN_NA);
        }
    }

    #[test]
    fn design_state_rejects_unrecognized_value() {
        for value in ["requried", "todo", "true", "waived", "waived:   ", "waived: 리뷰 상한 초과"] {
            assert_eq!(design_state(&v(value)), DESIGN_INVALID, "{value}");
        }
    }

    #[test]
    fn resolve_design_defaults_by_estimate() {
        for (estimate, want) in [(Some("large"), DESIGN_REQUIRED), (Some("medium"), DESIGN_NA), (Some("small"), DESIGN_NA), (None, DESIGN_NA)] {
            assert_eq!(resolve_design(None, estimate), want, "{estimate:?}");
        }
    }

    #[test]
    fn resolve_design_honors_explicit_override() {
        for explicit in ["required", "n/a", "done"] {
            assert_eq!(resolve_design(Some(explicit), Some("small")), explicit);
        }
    }

    #[test]
    fn validate_design_rejects_bad_value_and_accepts_forms() {
        assert!(validate_design("bogus").is_some_and(|reason| reason.contains("bogus")));
        for ok in ["required", "done", "n/a"] {
            assert_eq!(validate_design(ok), None);
        }
    }

    #[test]
    fn validate_design_rejects_the_abolished_exemption_value() {
        assert!(validate_design("waived: 리뷰 상한 초과").is_some_and(|reason| reason.contains("waived")));
    }

    #[test]
    fn design_placeholder_tokens_live_in_shipped_template() {
        let skeleton = skeleton();
        for token in DESIGN_PLACEHOLDERS {
            assert!(skeleton.contains(token), "설계 뼈대 토큰 {token:?} 이 출하 템플릿에 없음");
        }
        assert_eq!(DESIGN_PLACEHOLDERS.len(), DESIGN_PLACEHOLDER_LABELS.len());
    }

    #[test]
    fn root_template_declares_design_field_and_section() {
        let (frontmatter, body) = template_parts();
        let design = frontmatter.lines().find_map(|line| line.strip_prefix("design:")).unwrap();
        assert_eq!(design.split('#').next().unwrap().trim(), DESIGN_NA);
        assert!(body.contains(DESIGN_SECTION));
    }

    #[test]
    fn each_design_placeholder_is_detected() {
        for token in DESIGN_PLACEHOLDERS {
            let body = body(&format!("{DESIGN_FILLED}- 잔존 뼈대: {token}\n\n"));
            assert!(!design_issues("T-0001", &body, &v(DESIGN_DONE)).is_empty(), "{token}");
        }
    }

    #[test]
    fn placeholder_quoted_outside_the_design_section_is_not_a_gap() {
        for token in DESIGN_PLACEHOLDERS {
            let body = format!("{}\n메모: 뼈대 문장 '{token}' 을 인용해 설명한다.\n", body(DESIGN_FILLED));
            assert!(design_issues("T-0001", &body, &v(DESIGN_DONE)).is_empty(), "{token}");
        }
    }

    #[test]
    fn required_with_unfilled_section_is_flagged() {
        let issues = design_issues("T-0001", &body(&skeleton()), &v(DESIGN_REQUIRED));
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].1, "design-pending");
        for label in DESIGN_PLACEHOLDER_LABELS {
            assert!(issues[0].2.contains(label), "{label}");
        }
    }

    #[test]
    fn required_with_filled_section_still_needs_promotion() {
        let issues = design_issues("T-0001", &body(DESIGN_FILLED), &v(DESIGN_REQUIRED));
        assert_eq!(issues.len(), 1);
        assert!(issues[0].2.contains(DESIGN_DONE));
    }

    #[test]
    fn done_with_filled_section_is_clean() {
        assert!(design_issues("T-0001", &body(DESIGN_FILLED), &v(DESIGN_DONE)).is_empty());
    }

    #[test]
    fn done_with_missing_section_is_flagged() {
        let body = body("");
        assert!(!body.contains(DESIGN_SECTION));
        let issues = design_issues("T-0001", &body, &v(DESIGN_DONE));
        assert_eq!(issues.len(), 1);
        assert!(issues[0].2.contains(DESIGN_SECTION));
    }

    #[test]
    fn na_ignores_design_section() {
        for design in [Value::Null, v("n/a")] {
            assert!(design_issues("T-0001", &body(&skeleton()), &design).is_empty());
        }
    }

    #[test]
    fn invalid_value_is_flagged_once() {
        let issues = design_issues("T-0001", &body(DESIGN_FILLED), &v("requried"));
        assert!(issues.len() == 1 && issues[0].2.contains("requried"));
    }

    #[test]
    fn design_issue_is_single_line_at_most() {
        for design in [Value::Null, v("n/a"), v("waived: x"), v("required"), v("done"), v("bogus")] {
            for section in [skeleton(), DESIGN_FILLED.to_string(), String::new()] {
                assert!(design_issues("T-0001", &body(&section), &design).len() <= 1);
            }
        }
    }

    #[test]
    fn large_estimate_with_na_design_is_readvised() {
        let issues = design_estimate_advisory("T-0601", &v("large"), &v("n/a"));
        assert_eq!(issues.len(), 1);
        assert_eq!((issues[0].0.as_str(), issues[0].1.as_str()), ("T-0601", "design-estimate"));
        assert!(issues[0].2.contains("large") && issues[0].2.contains("required"));
    }

    #[test]
    fn missing_design_field_counts_as_na() {
        assert_eq!(design_estimate_advisory("T-0601", &v("large"), &Value::Null).len(), 1);
    }

    #[test]
    fn readvisory_stays_silent_outside_its_scope() {
        let cases = [
            (Some("small"), Some("n/a")),
            (Some("medium"), None),
            (None, Some("n/a")),
            (Some(""), Some("n/a")),
            (Some("large"), Some("required")),
            (Some("large"), Some("done")),
            (Some("large"), Some("requried")),
            (Some("LARGE"), Some("required")),
        ];
        for (estimate, design) in cases {
            assert!(design_estimate_advisory("T-0601", &opt(estimate), &opt(design)).is_empty(), "{estimate:?} {design:?}");
        }
    }

    #[test]
    fn prose_heading_prefix_is_not_the_design_section() {
        let body = body("## 설계 검토 이력\n- 2026-08-09 PM 이 구두로 확인했다.\n\n");
        assert_eq!(design_section_gaps(&body), [format!("{DESIGN_SECTION} 절 부재")]);
        assert_eq!(design_issues("T-0601", &body, &v(DESIGN_DONE)).len(), 1);
    }

    #[test]
    fn fenced_design_heading_is_not_the_design_section() {
        let body = body("## 참고 인용\n```md\n## 설계\n- **불변식**: 예시다.\n```\n\n");
        assert_eq!(design_section_gaps(&body), [format!("{DESIGN_SECTION} 절 부재")]);
    }

    #[test]
    fn exact_heading_line_is_the_design_section() {
        assert!(design_section_gaps(&body(DESIGN_FILLED)).is_empty());
        assert!(design_section_gaps(&body(&DESIGN_FILLED.replacen("## 설계\n", "## 설계   \n", 1))).is_empty());
    }

    #[test]
    fn parenthesized_subtitle_is_still_the_design_section() {
        for heading in ["## 설계 (DRAFT — 리뷰 전)", "## 설계 (T-0594)", "## 설계(초안)"] {
            assert!(design_section_gaps(&body(&DESIGN_FILLED.replacen("## 설계\n", &format!("{heading}\n"), 1))).is_empty(), "{heading}");
        }
    }

    #[test]
    fn subtitled_headings_are_sliced_by_the_same_rule() {
        let body = body(DESIGN_FILLED);
        assert!(!crate::completion_rules::dod_section_texts(&body).is_empty());
        assert!(!crate::completion_rules::dod_open_items(&body).is_empty());
    }

    #[test]
    fn emptied_design_section_no_longer_passes() {
        let want: Vec<String> = DESIGN_PLACEHOLDER_LABELS.iter().map(|label| format!("{label} 항목 부재")).collect();
        for section in ["## 설계\n\n", "## 설계\n설계는 리뷰에서 구두로 합의했다.\n\n", "## 설계\n- 뼈대를 지웠다.\n- 항목 이름도 없다.\n\n"] {
            assert_eq!(design_section_gaps(&body(section)), want, "{section:?}");
            let issues = design_issues("T-0602", &body(section), &v(DESIGN_DONE));
            assert!(issues.len() == 1 && issues[0].2.contains("미충전"), "{section:?}");
        }
    }

    #[test]
    fn declared_item_without_a_value_is_a_gap() {
        let section = "## 설계\n- **경계 실측**: `pm board lint` 실행 → rc=0 확인.\n- **불변식**:\n- **표면 상한**: 입력은 frontmatter 문자열 하나 — 유한.\n- **테스트 전략**:   \n\n";
        assert_eq!(design_section_gaps(&body(section)), ["불변식 값 없음", "테스트 전략 값 없음"]);
    }

    #[test]
    fn value_written_as_sub_bullets_is_not_an_empty_value() {
        let section = "## 설계\n- **경계 실측**: 실행 로그로 확인.\n- **불변식**:\n  - 어떤 입력에도 rc 는 0 또는 1 이다.\n- **표면 상한**: 상태 5종으로 유한.\n- **테스트 전략**:\n  - 경계값 3종 · 실패 경로 1종.\n\n";
        assert!(design_section_gaps(&body(section)).is_empty());
    }

    #[test]
    fn missing_one_item_names_exactly_that_item() {
        let section = DESIGN_FILLED.replace("- **표면 상한**: 입력은 frontmatter 문자열 하나 — 상태 5종으로 유한.\n", "");
        assert_eq!(design_section_gaps(&body(&section)), ["표면 상한 항목 부재"]);
    }

    #[test]
    fn skeleton_still_reports_one_gap_per_item() {
        assert_eq!(design_section_gaps(&body(&skeleton())), DESIGN_PLACEHOLDER_LABELS);
    }

    #[test]
    fn filled_section_stays_clean_and_claimable() {
        assert!(design_section_gaps(&body(DESIGN_FILLED)).is_empty());
        assert!(design_issues("T-0602", &body(DESIGN_FILLED), &v(DESIGN_DONE)).is_empty());
    }

    #[test]
    fn item_detection_accepts_all_bullet_markers() {
        for bullet in ["-", "*", "+"] {
            let lines: Vec<String> = DESIGN_PLACEHOLDER_LABELS.iter().enumerate().map(|(i, label)| format!("{bullet} {label}: 실값 {}.", i + 1)).collect();
            assert!(design_section_gaps(&body(&format!("## 설계\n{}\n\n", lines.join("\n")))).is_empty(), "{bullet}");
        }
    }

    const SPEC_LF: &str = "---\nid: T-0001\ntitle: x\ncluster: C-demo\ndesign: required\n---\n# T-0001 x\n\n## 설계\n- 경계 실측: a\n";

    /// 머리말·설계 근거 판정이 CRLF 명세에서 LF 와 같다(클러스터 좌표 읽기 `ticket_cluster_from_text` 는 Rust 에 아직 없어 그 단언은 대응표에 적었다).
    #[test]
    fn crlf_spec_reads_like_lf_for_design_evidence_and_cluster() {
        let crlf = SPEC_LF.replace('\n', "\r\n");
        let parse = |text: &str| crate::ticket_rules::parse_ticket_text(text, "<명세>").unwrap().0;
        assert_eq!(parse(&crlf), parse(SPEC_LF));
        assert_eq!(parse(SPEC_LF).get("cluster"), Some(&v("C-demo")));
        assert_eq!(design_evidence_problem("T-0001", &crlf, &[]), design_evidence_problem("T-0001", SPEC_LF, &[]));
    }

    #[test]
    fn bom_spec_reads_like_plain_spec_for_frontmatter_cluster_and_design() {
        let parse = |text: &str| crate::ticket_rules::parse_ticket_text(text, "<명세>").unwrap().0;
        let plain = parse(SPEC_LF);
        let plain_design = design_evidence_problem("T-0001", SPEC_LF, &[]);
        for bom in [format!("\u{feff}{SPEC_LF}"), format!("\u{feff}{}", SPEC_LF.replace('\n', "\r\n"))] {
            assert_eq!(parse(&bom), plain);
            assert_eq!(design_evidence_problem("T-0001", &bom, &[]), plain_design);
        }
    }

    /// 머리말이 매핑이 아닌 명세(목록·글·정수)는 패닉 없이 거절 사유를 낸다. 거절 글에 형 이름이 든다(null 머리말은 읽을 때 빈 매핑이다).
    #[test]
    fn non_mapping_frontmatter_is_refused_with_reason() {
        for (head, type_name) in [("- a\n- b", "list"), ("just text", "str"), ("1", "int")] {
            let spec = format!("---\n{head}\n---\n# T-0001 x\n");
            let reason = design_evidence_problem("T-0001", &spec, &[]).expect("거절 사유");
            assert!(
                reason.starts_with(&format!(
                    "developer 라운드 준비 거부 — 명세 머리말이 매핑이 아니라 설계 근거를 판정할 수 없음 ({type_name}) — "
                )),
                "{reason}"
            );
        }
    }
}
