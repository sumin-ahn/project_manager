//! 티켓 설계 단계 판정 (Python `domain/design_rules.py`): `design:` 값 정규화, `## 설계` 절 네 항목 충전 판정,
//! developer 라운드 준비 전 설계 근거 판정.

use crate::markdown_text::{section_text, strip_code};
use crate::round_rules::Round;
use crate::ticket_rules::{parse_ticket_text, py_dict_get};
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

/// 파이썬 정규식 `\s`(str.isspace 글자). Rust `\s` 는 `\x1c`~`\x1f` 를 빼므로 글자를 늘어놓는다.
const PY_SPACE_CLASS: &str = r"[\t-\r\x1c-\x20\x85\xa0\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}]";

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
        DESIGN_PLACEHOLDER_LABELS.map(|label| {
            let s = PY_SPACE_CLASS;
            let pattern = format!(r"^{s}*[-*+]{s}*\**{s}*{}{s}*\**{s}*[:：](?P<value>.*)$", regex::escape(label));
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

/// `design_evidence_problem` — developer 라운드 준비 직전 설계 근거 판정. 통과면 None, 아니면 거부 사유 한 줄.
///
/// 머리말이 매핑이 아닌 참 값(목록·글 등)이면 Python 은 `AttributeError` 로 끝난다. 이 함수도 그 자리에서 패닉한다.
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
    let design = py_dict_get(&fm, "design").cloned().unwrap_or(Value::Null);
    let state = design_state(&design);
    if state == DESIGN_INVALID {
        return Some(format!(
            "developer 라운드 준비 거부 — design 값 인식 불가: {} — {fix}",
            py_repr_str(&py_str(&design))
        ));
    }
    if rounds.iter().any(|round| round.role == "architect" && !round.pending) {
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
