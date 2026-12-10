//! domain README 의 coverage 주장 규칙 (Python `app/doc_coverage.py` 의 순수 부분): 집계 명령, claim 표지, 수치형
//! coverage 산문, 엔진 coverage 문맥.
//!
//! 수치 산문 패턴의 앞뒤 확인(lookaround)은 regex crate 에 없어 같은 참·거짓을 내는 꼴로 옮겼다(T-1111 동작 규칙 5).
//! 문자 종류와 대소문자 무시는 crate 의 뜻이다(공통 규칙).

use regex::Regex;
use std::sync::OnceLock;

/// README 가 가리키는 집계 명령(Windows 1순위 런처)과 허용하는 다른 표기.
pub const COVERAGE_COMMAND: &str = "py -3.12 .project_manager/tools/domain.py coverage";
pub const COVERAGE_COMMAND_ALTERNATES: [&str; 2] =
    ["python3 .project_manager/tools/domain.py coverage", "python .project_manager/tools/domain.py coverage"];

fn compiled(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("고정 정규식"))
}

/// `COVERAGE_CLAIM_RE`.
fn claim() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, r"(?i)<!--\s*domain-coverage-claim:\s*(complete|incomplete)\s*-->")
}

/// `COVERAGE_CLAIM_INTENT_RE`.
fn claim_intent() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, r"(?i)<!--\s*domain-coverage-claim\s*:")
}

/// `re.sub(r"<!--.*?-->", "", body, flags=re.DOTALL)`.
fn html_comment() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, r"(?s)<!--.*?-->")
}

/// 수치 패턴 4·5 의 coverage 문맥 낱말.
const CONTEXT_WORDS: &str = "(?:엔진|도구|면제|gap|갭|coverage|커버리지)";
/// `_has_engine_coverage_context` 가 `엔진` 과 함께 찾는 낱말(`엔진` 은 들지 않는다).
const ENGINE_CONTEXT_WORDS: &str = "(?:도구|면제|gap|갭|coverage|커버리지)";
/// 원 단위·백분율 앞의 0 은 빼는 뒤 확인(`0(?!\d|\.\d|\s*(?:원|%))`).
const ZERO_FOLLOW: &str = r"(?i)\A(?:\d|\.\d|\s*(?:원|%))";
/// 패턴 2 의 `0` 까지(끝에서 맞는 꼴).
const EXEMPTION_ZERO_TO_END: &str =
    r"(?i)면제(?:\s*\([^)\n]{1,24}\)|\s+[A-Za-z가-힣][A-Za-z가-힣_-]{0,23})?\s*[는은]?\s*[=:]?\s*0\z";

/// `NUMERIC_COVERAGE_CLAIM_PATTERNS` 가운데 앞뒤 확인 없이 옮긴 넷(1, 3, 4, 5). 패턴 2 는 `exemption_zero` 가 푼다.
fn numeric_patterns() -> &'static [Regex; 4] {
    static RES: OnceLock<[Regex; 4]> = OnceLock::new();
    RES.get_or_init(|| {
        let build = |pattern: String| Regex::new(&pattern).expect("고정 정규식");
        [
            build(r"(?i)엔진\s+(?:\d+\s*(?:개\s*)?도구|도구\s*\d+\s*개)".into()),
            // `(?<!\d)` → `(?:\A|\D)`, 끝 `(?![A-Za-z])` → `(?:\z|[^A-Za-z])`.
            build(
                r"(?i)(?:\A|\D)\d+\s*=\s*\d+\s+(?:concept|guide|research)(?:\s*/\s*(?:concept|guide|research))*\s*\+\s*\d+\s+(?:concept|guide|research)(?:\z|[^A-Za-z])"
                    .into(),
            ),
            // `[^.!?\n]{0,80}(?<!\d)` → `(?:[^.!?\n]{0,79}[^.!?\n\d])?`, `\d+(?!\d)` → `\d+(?:\z|\D)`.
            build(format!(
                r"(?i){CONTEXT_WORDS}(?:[^.!?\n]{{0,79}}[^.!?\n\d])?\d+\s*=\s*\d+\s*\+\s*\d+(?:\z|\D)"
            )),
            // `(?<!\d)` → `(?:\A|\D)`, `\d+(?!\d)[^.!?\n]{0,80}` → `\d+(?:[^.!?\n\d][^.!?\n]{0,79})?`.
            build(format!(
                r"(?i)(?:\A|\D)\d+\s*=\s*\d+\s*\+\s*\d+(?:[^.!?\n\d][^.!?\n]{{0,79}})?{CONTEXT_WORDS}"
            )),
        ]
    })
}

fn exemption_zero_to_end() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, EXEMPTION_ZERO_TO_END)
}

fn zero_follow() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, ZERO_FOLLOW)
}

/// 패턴 2(`면제 … 0`)의 search — `0` 까지 맞은 자리마다 뒤 글이 숫자·소수·원·% 가 아닌지 본다.
fn exemption_zero(prose: &str) -> bool {
    prose.char_indices().filter(|(_, c)| *c == '0').any(|(index, _)| {
        let end = index + 1;
        exemption_zero_to_end().is_match(&prose[..end]) && !zero_follow().is_match(&prose[end..])
    })
}

fn engine_word() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, r"(?i)\b엔진\b")
}

fn context_word() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, &format!("(?i){ENGINE_CONTEXT_WORDS}"))
}

/// `COVERAGE_CLAIM_RE.findall(body)` — 표지의 값들(쓴 그대로).
pub fn claim_values(body: &str) -> Vec<String> {
    claim().captures_iter(body).map(|found| found.get(1).expect("묶음 1").as_str().to_string()).collect()
}

/// `COVERAGE_CLAIM_INTENT_RE.findall(body)` 의 수.
pub fn claim_intent_count(body: &str) -> usize {
    claim_intent().find_iter(body).count()
}

fn without_comments(body: &str) -> std::borrow::Cow<'_, str> {
    html_comment().replace_all(body, "")
}

/// `_numeric_coverage_prose_finding(body)` 이 finding 을 내는가(HTML 주석을 뺀 산문에 수치 패턴이 있는가).
pub fn numeric_coverage_prose(body: &str) -> bool {
    let prose = without_comments(body);
    numeric_patterns().iter().any(|pattern| pattern.is_match(&prose)) || exemption_zero(&prose)
}

/// `_has_engine_coverage_context(body)` — 주석을 뺀 산문에 낱말 `엔진` 과 coverage 문맥 낱말이 함께 있는가.
pub fn has_engine_coverage_context(body: &str) -> bool {
    let prose = without_comments(body);
    engine_word().is_match(&prose) && context_word().is_match(&prose)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 기대값은 Python `_numeric_coverage_prose_finding(s) is not None` 이다.
    #[test]
    fn lookaround_rewrites_keep_search_truth() {
        let cases = [
            ("도구1=2+3", true),
            ("도구 12=2+3", true),
            ("1=2+3엔진", true),
            ("1=2+34", false),
            ("면제 0", true),
            ("면제 0개", true),
            ("면제 0원", false),
            ("면제 0%", false),
            ("면제 01", false),
            ("면제 0.5", false),
            ("면제 0.x", true),
            ("<!-- 면제 0 -->", false),
            ("1 = 2 concept + 3 guide.", true),
            ("1 = 2 concept + 3 guides", false),
            ("x1=2+3 엔진", true),
            ("엔진 3개 도구", true),
            ("면제(abc) 는 0", true),
            ("면제 =   0 원", false),
        ];
        for (text, want) in cases {
            assert_eq!(numeric_coverage_prose(text), want, "{text}");
        }
    }
}
