//! 티켓 본문 양식 검사와 사실 검사의 글·인용 해석 (Python `app/body_lint.py` 의 순수 몫).
//!
//! 형식 검사(placeholder·빠진 절·빈 touches)와 인용 찾기, 사실 검사가 내는 글을 만든다. 파일을 보는 몫(인용 파일·touches 실재)은 `pm-infra` 의 같은 이름 모듈이다.

use crate::finish_rules::NO_FILES;
use crate::markdown_text::{section_name, split_sections, strip_code};
use crate::ticket_rules::py_decimal_value;
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::sync::OnceLock;

/// 양식 뼈대 문장(`_PLACEHOLDERS`) — 채우면 사라진다.
pub const PLACEHOLDERS: [&str; 8] = [
    "무엇을 만들 / 바꿀 / 검증할지",
    "이 ticket 이 만들거나 바꾸는",
    "구현 방향에 대한 확정 사항",
    "핵심 산출물 (파일, 동작)",
    "[[architecture]] 관련 절",
    "[[xxxxx]]",
    "T-XXXX",
    "<제목>",
];
/// 전역 lint 의 필수 절(`_REQUIRED_SECTIONS`).
pub const REQUIRED_SECTIONS: [&str; 3] = ["## 목표", "## 완료 조건", "## 참고"];
/// 발행·승격의 필수 절(`_STRICT_REQUIRED_SECTIONS`).
pub const STRICT_REQUIRED_SECTIONS: [&str; 5] = ["## 목표", "## 인터페이스", "## 결정", "## 완료 조건", "## 참고"];

pub const PLACEHOLDER_KIND: &str = "placeholder";
pub const THIN_KIND: &str = "thin";
pub const TOUCHES_MISSING_KIND: &str = "touches-missing";
pub const CITATION_KIND: &str = "citation-unresolved";
pub const UNVERIFIABLE_KIND: &str = "content-unverifiable";
/// promote 가 경고로만 내는 종류(`_PROMOTE_ADVISORY_KINDS`).
pub const PROMOTE_ADVISORY_KINDS: [&str; 2] = [TOUCHES_MISSING_KIND, UNVERIFIABLE_KIND];
/// 트리 좌표가 아닌 인용 표기의 머리(`_OFF_TREE_CITATION_PREFIXES`).
pub const OFF_TREE_CITATION_PREFIXES: [&str; 3] = ["/", "~", ".."];
/// 하위 폴더 기준 인용 해소에서 빼는 폴더(`_CITATION_INDEX_PRUNE_DIRS`).
pub const CITATION_INDEX_PRUNE_DIRS: [&str; 8] =
    [".git", "__pycache__", ".mypy_cache", ".pytest_cache", ".ruff_cache", "node_modules", ".venv", "venv"];

/// 검사 결과 한 건 — Python `(tid, kind, detail)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LintIssue {
    pub tid: String,
    pub kind: &'static str,
    pub detail: String,
}

impl LintIssue {
    fn new(tid: &str, kind: &'static str, detail: String) -> LintIssue {
        LintIssue { tid: tid.to_string(), kind, detail }
    }

    /// promote 가 경고로만 내는 종류인가.
    pub fn is_promote_advisory(&self) -> bool {
        PROMOTE_ADVISORY_KINDS.contains(&self.kind)
    }
}

/// `_body_lint_issues` 의 형식 몫. placeholder(코드 지운 산문), 빠진 절(원 본문). `strict_sections` 면 빈 `touches` 도.
pub fn format_issues(tid: &str, body: &str, strict_sections: bool, touches: Option<&Value>) -> Vec<LintIssue> {
    let mut issues = Vec::new();
    let prose = strip_code(body);
    for placeholder in PLACEHOLDERS {
        if prose.contains(placeholder) {
            issues.push(LintIssue::new(tid, PLACEHOLDER_KIND, format!("unfilled template text: {}", py_repr_str(placeholder))));
        }
    }
    let required: &[&str] = if strict_sections { &STRICT_REQUIRED_SECTIONS } else { &REQUIRED_SECTIONS };
    for section in required {
        if !body.contains(section) {
            issues.push(LintIssue::new(tid, THIN_KIND, format!("missing standard section: {section}")));
        }
    }
    if strict_sections && !has_items(touches) {
        issues.push(LintIssue::new(tid, THIN_KIND, format!("touches 가 비어 있다. 고칠 파일이 없으면 {NO_FILES} 을 적는다")));
    }
    issues
}

/// 채우지 않은 절의 이름. 양식의 자리 글이 남은 절과 빠진 절을 양식의 차례로 한 번씩이고, 절 밖의 자리 글은 `제목` 이다. 비었으면 본문에서
/// `format_issues(…, true)` 도 비었다.
pub fn empty_sections(body: &str) -> Vec<String> {
    let (preamble, sections) = split_sections(&strip_code(body));
    let unfilled = |text: &str| PLACEHOLDERS.iter().any(|placeholder| text.contains(placeholder));
    let mut found: Vec<String> = unfilled(&preamble).then(|| "제목".to_string()).into_iter().collect();
    for required in STRICT_REQUIRED_SECTIONS {
        let mine = sections.iter().find(|(heading, _)| heading.starts_with(required));
        if !body.contains(required) || mine.is_some_and(|(heading, text)| unfilled(heading) || unfilled(text)) {
            found.push(section_name(required).to_string());
        }
    }
    let others = sections.iter().filter(|(heading, text)| !STRICT_REQUIRED_SECTIONS.iter().any(|required| heading.starts_with(required)) && (unfilled(heading) || unfilled(text)));
    found.extend(others.map(|(heading, _)| section_name(heading).to_string()));
    found
}

/// `touches` 에 글이 있는 항목이 하나라도 있는가.
pub fn has_items(touches: Option<&Value>) -> bool {
    match touches {
        Some(Value::Seq(items)) => items.iter().any(|item| !py_strip(&py_str(item)).is_empty()),
        Some(Value::Null) | None => false,
        Some(value) => !py_strip(&py_str(value)).is_empty(),
    }
}

/// 인용한 줄 번호. Python 은 큰 정수로 비교하므로 u64 를 넘는 값은 어떤 파일의 줄 수보다도 크다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CitedLine {
    Number(u64),
    Beyond,
}

impl CitedLine {
    /// `line < 1 or line > total` — 줄 범위를 벗어났는가.
    pub fn out_of_range(self, total: usize) -> bool {
        match self {
            CitedLine::Number(line) => line < 1 || line > total as u64,
            CitedLine::Beyond => true,
        }
    }
}

/// 본문 `파일:줄` 인용 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Citation {
    /// 본문에 적힌 `경로:줄`(같은 글은 한 번만 판정한다).
    pub text: String,
    /// `\` 를 `/` 로 바꾼 경로.
    pub path: String,
    pub line: CitedLine,
    /// 폴더 구분이 있고 트리 밖 표기가 아니라 판정할 수 있는가(아니면 판정불능으로 센다).
    pub checkable: bool,
}

/// `_CITATION_RE` — 백틱 span 안의 `<경로>.<확장자>:<줄>`. 게으른 반복과 왼쪽 우선 결과가 Python 과 같다.
fn citation_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"`(?P<path>[^`\s]+?\.[A-Za-z0-9]{1,6}):(?P<line>\d+)`").expect("인용 정규식")
    })
}

/// `int(<\d 열>)` — u64 를 넘으면 `Beyond`.
fn cited_line(digits: &str) -> CitedLine {
    let mut number: u64 = 0;
    for c in digits.chars() {
        let digit = py_decimal_value(c).expect("정규식이 고른 숫자");
        match number.checked_mul(10).and_then(|n| n.checked_add(u64::from(digit))) {
            Some(next) => number = next,
            None => return CitedLine::Beyond,
        }
    }
    CitedLine::Number(number)
}

/// `_citation_issues` 의 찾기 몫 — 펜스를 지운 산문에서 처음 나온 인용 하나씩, 본문 순서.
pub fn citations(prose: &str) -> Vec<Citation> {
    let mut seen: Vec<String> = Vec::new();
    let mut found = Vec::new();
    for caps in citation_re().captures_iter(prose) {
        let text = format!("{}:{}", &caps["path"], &caps["line"]);
        if seen.contains(&text) {
            continue;
        }
        seen.push(text.clone());
        let path = caps["path"].replace('\\', "/");
        let checkable = path.contains('/') && !OFF_TREE_CITATION_PREFIXES.iter().any(|head| path.starts_with(head));
        found.push(Citation { text, path, line: cited_line(&caps["line"]), checkable });
    }
    found
}

/// 인용 파일이 소유 트리에 없다(차단).
pub fn citation_missing_issue(tid: &str, citation: &str) -> LintIssue {
    LintIssue::new(
        tid,
        CITATION_KIND,
        format!(
            "인용 `{citation}` 의 파일이 소유 트리에 없다 (repo 루트 기준·하위 디렉터리 기준 어느 표기로도 해소되지 않는다) — 경로를 실측해 고쳐라"
        ),
    )
}

/// 인용 줄 번호가 그 파일 줄 수를 넘는다(차단).
pub fn citation_range_issue(tid: &str, citation: &str, total: usize) -> LintIssue {
    LintIssue::new(tid, CITATION_KIND, format!("인용 `{citation}` 이 줄 범위를 넘는다 (그 파일은 {total}줄) — 실측값으로 고쳐라"))
}

/// touches 가운데 어느 소유 트리에도 없는 것(경고).
pub fn touches_missing_issue(tid: &str, missing: &[String]) -> LintIssue {
    LintIssue::new(
        tid,
        TOUCHES_MISSING_KIND,
        format!(
            "touches {}건이 어느 소유 트리에도 없다: {} — 신설 예정이면 그대로 두고, 오타·옛 경로면 고쳐라 (경고·차단 아님)",
            missing.len(),
            missing.join(" · ")
        ),
    )
}

/// 판정불능 합계 한 줄 — 두 수가 모두 0 이면 None.
pub fn unverifiable_issue(tid: &str, touches: usize, citations: usize) -> Option<LintIssue> {
    let mut counted = Vec::new();
    if touches > 0 {
        counted.push(format!("touches 좌표 {touches}건"));
    }
    if citations > 0 {
        counted.push(format!("basename 단독/트리 밖 인용 {citations}건"));
    }
    (!counted.is_empty()).then(|| {
        LintIssue::new(
            tid,
            UNVERIFIABLE_KIND,
            format!("판정불능 — {} (통과 조건의 검사 범위 밖 · 통과로 세지 않는다)", counted.join(" · ")),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `test_board_promote_fill_check.py` 의 상수 둘 — 발행·승격의 엄격 절 다섯과 전역 lint 의 절 셋.
    #[test]
    fn strict_sections_extend_required_sections() {
        assert_eq!(STRICT_REQUIRED_SECTIONS, ["## 목표", "## 인터페이스", "## 결정", "## 완료 조건", "## 참고"]);
        assert!(REQUIRED_SECTIONS.iter().all(|section| STRICT_REQUIRED_SECTIONS.contains(section)));
        assert!(PROMOTE_ADVISORY_KINDS.contains(&TOUCHES_MISSING_KIND));
    }

    /// 인용 경로 글자 집합의 공백은 regex crate 의 `\s` 다(공통 규칙). U+001C~U+001F 는 경로 글자라 Python 과 갈린다(다른 동작 16).
    #[test]
    fn unit_separator_is_a_path_character_in_citations() {
        let found = citations("`src/a\x1fb.rs:3` 와 `src/a b.rs:4`");
        assert_eq!(found.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["src/a\x1fb.rs:3"]);
        assert_eq!(found[0].line, CitedLine::Number(3));
    }

    #[test]
    fn big_line_number_is_beyond_not_panic() {
        let found = citations("`a/b.md:99999999999999999999999`");
        assert_eq!(found[0].line, CitedLine::Beyond);
        assert!(found[0].line.out_of_range(usize::MAX));
        assert_eq!(cited_line("١٢"), CitedLine::Number(12));
    }

    // Python `test_board_promote_fill_check.py` 의 형식 검사 시험(이름 그대로). `_body_lint_issues` 의 기본 호출은 형식 검사뿐이다.
    const FULL_TEMPLATE_BODY: &str = "# T-0001 — 실제 제목\n\n## 목표\n무엇을 만들 / 바꿀 / 검증할지 1~3 문장.\n\n## 인터페이스\n이 ticket 이 만들거나 바꾸는 함수·클래스·CLI·데이터 형식의 시그니처/규격.\n\n## 결정\n구현 방향에 대한 확정 사항 (어떤 방식으로 / 왜). 미정 사항은 \"열린 질문\" 으로.\n\n## 완료 조건 (Definition of Done)\n- [ ] 핵심 산출물 (파일, 동작)\n\n## 참고\n- [[architecture]] 관련 절\n- 관련 ADR / spec: [[xxxxx]]\n- 패턴 reference (이미 done 된 비슷한 ticket): T-XXXX\n\n## 메모\n";
    const HALF_FILLED_BODY: &str = "# T-0001 — 실제 제목\n\n## 목표\n placeholder 검사를 절별로 강화한다(T-0366).\n\n## 인터페이스\n이 ticket 이 만들거나 바꾸는 함수·클래스·CLI·데이터 형식의 시그니처/규격.\n\n## 결정\n구현 방향에 대한 확정 사항 (어떤 방식으로 / 왜). 미정 사항은 \"열린 질문\" 으로.\n\n## 완료 조건 (Definition of Done)\n- [ ] board.py placeholder 집합 강화 + 테스트\n\n## 참고\n- [[architecture]] 관련 절\n- 관련 ADR / spec: [[xxxxx]]\n- 패턴 reference (이미 done 된 비슷한 ticket): T-XXXX\n\n## 메모\n";
    const FILLED_BODY: &str = "# T-0001 — 실제 제목\n\n## 목표\n promote 검사를 절별 placeholder 로 강화한다.\n\n## 인터페이스\n`board._PLACEHOLDERS` 에 인터페이스/결정/참고 뼈대 문장을 추가한다.\n\n## 결정\n placeholder 집합 재사용(단일 깔때기)로 promote 검사 강화·required-section 미추가.\n\n## 완료 조건 (Definition of Done)\n- [ ] board.py placeholder 집합 강화 + 단위 테스트\n\n## 참고\n- ADR-0049 4요소 authoring flow\n- T-0196 발행 검사 재사용\n\n## 메모\n";
    const SECTION_DELETED_BODY: &str = "# T-0001 — 실 제목\n\n## 목표\n실제 목표를 채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 실제 산출물\n\n## 참고\n- [[ADR-0049]]\n\n## 메모\n";

    /// 남은 자리 글과 빠진 절의 이름. 비었으면 발행 검사도 지나고, 하나라도 있으면 걸린다.
    #[test]
    fn empty_sections_agree_with_the_publish_check() {
        let template = include_str!("../../../.project_manager/wiki/tickets/_template.md");
        let body = template.splitn(3, "---\n").last().unwrap();
        assert_eq!(empty_sections(body), ["제목", "목표", "인터페이스", "결정", "완료 조건", "참고"]);
        assert!(empty_sections(FILLED_BODY).is_empty());
        assert_eq!(empty_sections(SECTION_DELETED_BODY), ["인터페이스", "결정"]);
        let touches = Value::Seq(vec![Value::Str("a.py".into())]);
        for placeholder in PLACEHOLDERS {
            for spot in ["## 메모\n", "## 목표\n", "# T-0001"] {
                let body = FILLED_BODY.replacen(spot, &format!("{spot} {placeholder}\n"), 1);
                assert_eq!(empty_sections(&body).len(), 1, "{placeholder} {spot}");
                assert!(!format_issues("T", &body, true, Some(&touches)).is_empty());
            }
            assert!(empty_sections(&FILLED_BODY.replace("## 메모\n", &format!("## 메모\n`{placeholder}`\n"))).is_empty());
        }
    }

    #[test]
    fn each_placeholder_token_is_detected() {
        for token in PLACEHOLDERS {
            let body = format!("{FILLED_BODY}\n간섭 문장: {token}\n");
            let issues = format_issues("T-0001", &body, false, None);
            assert!(issues.iter().any(|issue| issue.kind == PLACEHOLDER_KIND && issue.detail.contains(token)), "{token}");
        }
    }

    #[test]
    fn strengthened_tokens_present() {
        for token in ["이 ticket 이 만들거나 바꾸는", "구현 방향에 대한 확정 사항", "[[architecture]] 관련 절", "T-XXXX"] {
            assert!(PLACEHOLDERS.contains(&token), "{token}");
        }
    }

    #[test]
    fn full_template_body_blocked() {
        let issues = format_issues("T-0001", FULL_TEMPLATE_BODY, false, None);
        assert!(issues.iter().filter(|issue| issue.kind == PLACEHOLDER_KIND).count() >= 5);
    }

    #[test]
    fn half_filled_body_now_blocked() {
        let issues = format_issues("T-0001", HALF_FILLED_BODY, false, None);
        let details: Vec<&str> = issues.iter().map(|issue| issue.detail.as_str()).collect();
        let details = details.join(" ");
        assert!(!issues.is_empty());
        for token in ["이 ticket 이 만들거나 바꾸는", "구현 방향에 대한 확정 사항", "T-XXXX"] {
            assert!(details.contains(token), "{token}");
        }
        assert!(!details.contains("무엇을 만들 / 바꿀 / 검증할지") && !details.contains("핵심 산출물 (파일, 동작)"));
    }

    #[test]
    fn self_contained_body_passes() {
        assert!(format_issues("T-0001", FILLED_BODY, false, None).is_empty());
    }

    #[test]
    fn strict_check_catches_deleted_sections_global_lint_does_not() {
        assert!(format_issues("T-0001", SECTION_DELETED_BODY, false, None).is_empty());
        let strict = format_issues("T-0001", SECTION_DELETED_BODY, true, None);
        let details: String = strict.iter().map(|issue| issue.detail.clone()).collect::<Vec<_>>().join(" ");
        assert!(strict.iter().any(|issue| issue.kind == THIN_KIND));
        assert!(details.contains("## 인터페이스") && details.contains("## 결정"), "{details}");
    }

    /// 빈 `touches` 는 빈 절처럼 걸린다. 고칠 파일이 없다는 `none` 은 적은 것이다.
    #[test]
    fn empty_touches_are_a_gap_when_strict() {
        let seq = |items: &[&str]| Value::Seq(items.iter().map(|item| Value::Str(item.to_string())).collect());
        for (touches, gap) in [(None, true), (Some(Value::Null), true), (Some(seq(&[])), true), (Some(seq(&[" "])), true), (Some(seq(&["none"])), false), (Some(seq(&["src/a.rs"])), false)] {
            let issues = format_issues("T-0001", FILLED_BODY, true, touches.as_ref());
            let want: Vec<&str> = if gap { vec!["touches 가 비어 있다. 고칠 파일이 없으면 none 을 적는다"] } else { Vec::new() };
            assert_eq!(issues.iter().map(|issue| issue.detail.as_str()).collect::<Vec<_>>(), want, "{touches:?}");
            assert!(format_issues("T-0001", FILLED_BODY, false, touches.as_ref()).is_empty());
        }
    }
}
