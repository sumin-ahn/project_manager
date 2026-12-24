//! 티켓의 `design:` 값과, 구현을 맡기기 앞의 설계와 설계 리뷰의 판정.

use crate::round_rules::Round;
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::Value;

pub const DESIGN_REQUIRED: &str = "required";
pub const DESIGN_NA: &str = "n/a";
pub const DESIGN_INVALID: &str = "invalid";
/// 사람이 보는 글의 값 형식.
pub const DESIGN_VALUE_FORMS: &str = "required | n/a";
/// 자동 `required` 판정의 유일한 입력.
pub const DESIGN_REQUIRED_ESTIMATE: &str = "large";

const ARCHITECT: &str = "architect";
const DEVELOPER: &str = "developer";
const CODE_REVIEWER: &str = "code-reviewer";

/// `_design_state`. 없음·빈 값은 `n/a`, 두 값은 소문자로, 그 밖은 `invalid`.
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
        "n/a" => DESIGN_NA,
        _ => DESIGN_INVALID,
    }
}

/// 구현을 맡길 수 없는 까닭. 순번은 라운드의 것이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesignGap {
    NoDesign,
    /// 이 설계 뒤에 설계 리뷰가 없다.
    NotReviewed { design: u64 },
    /// 이 리뷰에서 받아들인 설계 지적 뒤에 새 설계가 없다.
    Reopened { review: u64 },
}

/// 이 리뷰 바로 앞의 설계나 구현 라운드가 설계인가.
pub fn is_design_review(rounds: &[Round], review: u64) -> bool {
    let before = rounds.iter().filter(|round| round.ordinal < review && (round.role == ARCHITECT || round.role == DEVELOPER));
    before.max_by_key(|round| round.ordinal).is_some_and(|round| round.role == ARCHITECT)
}

/// 구현을 맡길 수 없는 까닭. `rounds` 는 제출한 라운드, `accepted` 는 받아들였고 풀리지 않은 지적의 (리뷰 순번, 설계 지적인가)다.
pub fn design_gap(required: bool, rounds: &[Round], accepted: &[(u64, bool)]) -> Option<DesignGap> {
    let reopened = accepted.iter().filter(|(review, design)| *design || is_design_review(rounds, *review)).map(|(review, _)| *review).max();
    if !required && reopened.is_none() {
        return None;
    }
    let design = rounds.iter().filter(|round| round.role == ARCHITECT && round.ordinal > reopened.unwrap_or(0)).map(|round| round.ordinal).max();
    let Some(design) = design else { return Some(reopened.map_or(DesignGap::NoDesign, |review| DesignGap::Reopened { review })) };
    let reviewed = rounds.iter().any(|round| round.role == CODE_REVIEWER && round.ordinal > design && is_design_review(rounds, round.ordinal));
    (!reviewed).then_some(DesignGap::NotReviewed { design })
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
            "design 값 인식 불가: {} — {DESIGN_VALUE_FORMS} 중 하나",
            py_repr_str(design)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Value {
        Value::Str(text.into())
    }

    fn opt(text: Option<&str>) -> Value {
        text.map_or(Value::Null, v)
    }

    /// 역할 글자 하나씩의 라운드들. `a` 설계, `d` 구현, `r` 리뷰, `q` 시험, `s` 조사.
    fn rounds(roles: &str) -> Vec<Round> {
        let role = |letter| match letter {
            'a' => ARCHITECT,
            'd' => DEVELOPER,
            'r' => CODE_REVIEWER,
            'q' => "qa",
            _ => "researcher",
        };
        (1..).zip(roles.chars()).map(|(ordinal, letter)| Round { ordinal, role: role(letter).into(), file_name: String::new(), text: String::new(), pending: false }).collect()
    }

    /// 리뷰가 설계의 것인지는 바로 앞의 설계나 구현 라운드로 가른다.
    #[test]
    fn a_review_belongs_to_the_round_before_it() {
        for (roles, review, design) in [("ar", 2, true), ("adr", 3, false), ("asqr", 4, true), ("r", 1, false), ("ardrar", 6, true), ("ardrar", 4, false)] {
            assert_eq!(is_design_review(&rounds(roles), review), design, "{roles} {review}");
        }
    }

    #[test]
    fn a_required_ticket_needs_a_reviewed_design() {
        for (roles, gap) in [
            ("", Some(DesignGap::NoDesign)),
            ("sr", Some(DesignGap::NoDesign)),
            ("a", Some(DesignGap::NotReviewed { design: 1 })),
            ("ar", None),
            // 고쳐 낸 설계도 다시 리뷰한다.
            ("ara", Some(DesignGap::NotReviewed { design: 3 })),
            ("arar", None),
            ("ardrd", None),
            // 구현 뒤의 리뷰는 설계를 본 것이 아니다.
            ("adr", Some(DesignGap::NotReviewed { design: 1 })),
        ] {
            assert_eq!(design_gap(true, &rounds(roles), &[]), gap, "{roles}");
            assert_eq!(design_gap(false, &rounds(roles), &[]), None, "{roles}");
        }
    }

    /// 받아들인 설계 지적과 설계 리뷰의 지적은 새 설계와 그 리뷰가 있어야 풀린다. 설계가 필요 없던 티켓도 같다.
    #[test]
    fn accepted_design_findings_reopen_the_design() {
        for required in [true, false] {
            for (roles, accepted, gap) in [
                ("ardr", &[(4, true)][..], Some(DesignGap::Reopened { review: 4 })),
                ("ar", &[(2, false)], Some(DesignGap::Reopened { review: 2 })),
                ("ara", &[(2, false)], Some(DesignGap::NotReviewed { design: 3 })),
                ("arar", &[(2, false)], None),
                ("ardra", &[(4, true), (2, false)], Some(DesignGap::NotReviewed { design: 5 })),
                ("ardrar", &[(4, true)], None),
                ("ardr", &[(4, false)], None),
            ] {
                assert_eq!(design_gap(required, &rounds(roles), accepted), gap, "{required} {roles}");
            }
        }
        assert_eq!(design_gap(false, &rounds("dr"), &[(2, true)]), Some(DesignGap::Reopened { review: 2 }));
    }

    #[test]
    fn design_state_normalizes_both_forms() {
        for (value, want) in [("required", DESIGN_REQUIRED), ("n/a", DESIGN_NA), ("  Required  ", DESIGN_REQUIRED), ("N/A", DESIGN_NA)] {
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
        for value in ["requried", "done", "todo", "true", "waived", "waived:   ", "waived: 리뷰 상한 초과"] {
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
        for explicit in ["required", "n/a"] {
            assert_eq!(resolve_design(Some(explicit), Some("small")), explicit);
        }
    }

    #[test]
    fn validate_design_rejects_bad_value_and_accepts_forms() {
        assert!(validate_design("bogus").is_some_and(|reason| reason.contains("bogus")));
        for ok in ["required", "n/a"] {
            assert_eq!(validate_design(ok), None);
        }
    }

    #[test]
    fn validate_design_rejects_the_abolished_exemption_value() {
        assert!(validate_design("waived: 리뷰 상한 초과").is_some_and(|reason| reason.contains("waived")));
    }

    /// 출하한 티켓 양식의 값과 절.
    #[test]
    fn root_template_declares_the_design_field() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.project_manager/wiki/tickets/_template.md");
        let text = std::fs::read_to_string(path).unwrap();
        let design = text.lines().find_map(|line| line.strip_prefix("design:")).unwrap();
        assert_eq!(design.split('#').next().unwrap().trim(), DESIGN_NA);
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
            (Some("large"), Some("requried")),
            (Some("LARGE"), Some("required")),
        ];
        for (estimate, design) in cases {
            assert!(design_estimate_advisory("T-0601", &opt(estimate), &opt(design)).is_empty(), "{estimate:?} {design:?}");
        }
    }
}
