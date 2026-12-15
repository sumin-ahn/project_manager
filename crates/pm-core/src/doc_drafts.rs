//! domain 페이지 초안 양식 (Python `domain/doc_drafts.py`).
//!
//! capture-draft 가 만드는 초안의 slug, 머리말, 본문(출처 산문의 `## ` 제목 낮춤)을 둔다. Python 판과 다른 곳: covers 를 YAML 흐름
//! 꼴(`adr_rules::yaml_value`)로 쓴다. 평범한 glob 은 같은 바이트이고 `**` 로 시작하는 glob 만 따옴표가 붙는다(R5-02 다른 동작 18).

use crate::adr_rules::yaml_value;
use crate::doc_pages::DRAFT_STATUS;
use pm_pycompat::pyfmt::{py_isspace, py_strip};
use pm_pycompat::pyyaml::Value;

/// `--type` 기본값.
pub const DEFAULT_DRAFT_TYPE: &str = "research";
/// 초안 파일 이름 꼬리.
pub const DRAFT_SUFFIX: &str = ".draft.md";
/// 출처를 홈 기준 경로로 적지 못할 때(stdin·없음·홈 밖)의 자리 표시.
pub const SOURCE_TODO_PLACEHOLDER: &str = "<!-- TODO PM: 출처 -->";
/// 코드 울타리 표지의 최소 글자 수(``` ``` ``` · `~~~`).
const FENCE_MIN: usize = 3;

/// `slugify(title)` — 소문자로 바꾸고 ASCII 영숫자가 아닌 글자 덩어리를 `-` 하나로, 양끝 `-` 를 뗀다(영숫자가 없으면 빈 글).
pub fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut gap = false;
    for c in title.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !slug.is_empty() {
                slug.push('-');
            }
            gap = false;
            slug.push(c);
        } else {
            gap = true;
        }
    }
    slug
}

/// 줄이 코드 울타리 표지면 그 글자(`` ` `` 또는 `~`). `^\s*(`{3,}|~{3,})`.
fn fence_char(line: &str) -> Option<char> {
    let rest = line.trim_start_matches(py_isspace);
    let first = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    (rest.chars().take_while(|c| *c == first).count() >= FENCE_MIN).then_some(first)
}

/// `_demote_prose_headings(prose)` — 울타리 밖의 줄 머리 `## `(정확히 둘)을 `### ` 로. 닫는 울타리는 여는 것과 같은 글자일 때만이다.
pub fn demote_prose_headings(prose: &str) -> String {
    let mut open: Option<char> = None;
    let mut out: Vec<String> = Vec::new();
    for line in prose.split('\n') {
        if let Some(c) = fence_char(line) {
            match open {
                None => open = Some(c),
                Some(opened) if opened == c => open = None,
                Some(_) => {}
            }
            out.push(line.to_string());
            continue;
        }
        if open.is_none() && line.starts_with("## ") && !line[3..].starts_with('#') {
            out.push(format!("#{line}"));
        } else {
            out.push(line.to_string());
        }
    }
    out.join("\n")
}

/// `_yaml_quote(value)` — 큰따옴표로 감싸고 안의 `\`·`"` 를 탈출한다.
pub fn yaml_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `_draft_frontmatter(...)` — 여는·닫는 `---` 없는 머리말 줄들. covers 는 흐름 꼴 목록이다.
pub fn draft_frontmatter(title: &str, ptype: &str, covers: &[String], source: &str, today: &str) -> String {
    let covers = Value::Seq(covers.iter().map(|glob| Value::Str(glob.clone())).collect());
    format!(
        "title: {}\ntype: {ptype}\ncovers: {}\nrepo: self\nderived: false\nstatus: {DRAFT_STATUS}\nupdated: {today}\nsource: {}\n",
        yaml_quote(title),
        yaml_value(&covers),
        yaml_quote(source)
    )
}

/// `_draft_body(title, covers, prose, guide)` — 안내 블록, 제목, 양식 절과 출처 산문(제목 낮춤 뒤 그대로).
pub fn draft_body(title: &str, covers: &[String], prose: &str, guide: &str) -> String {
    let covers_todo = if covers.is_empty() { "<!-- TODO PM: covers 글롭 (담당 코드) -->\n\n" } else { "" };
    let guide_block = if py_strip(guide).is_empty() { String::new() } else { format!("{}\n\n", py_strip(guide)) };
    let prose_block = if py_strip(prose).is_empty() { "<!-- TODO PM: 조사 prose (--source) -->".to_string() } else { demote_prose_headings(prose) };
    format!(
        "{guide_block}# {title}\n\n## 한 줄\n<!-- TODO PM: 한 줄 요약 -->\n\n{covers_todo}## 조사 결과\n{prose_block}\n\n## gotcha · 디버깅\n\n## 관련\n"
    )
}

#[cfg(test)]
mod tests {
    //! Python `test_domain.py` 의 capture-draft 단위 몫(slug·제목 낮춤·머리말).
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// `test_capture_draft_slug_from_title_when_unspecified` 의 slug 몫.
    #[test]
    fn slug_from_title() {
        assert_eq!(slugify("Factor Beta Analysis"), "factor-beta-analysis");
        assert_eq!(slugify("  --A.b  C!! "), "a-b-c");
        assert_eq!(slugify("v2 결정 X"), "v2-x");
    }

    /// `test_capture_draft_non_ascii_title_falls_back_to_draft_slug` 의 slug 몫 — 영숫자가 없으면 빈 글(부르는 쪽이 `draft`).
    #[test]
    fn non_ascii_title_gives_empty_slug() {
        assert_eq!(slugify("순 한글 제목"), "");
        assert_eq!(slugify("— · —"), "");
    }

    /// `test_capture_draft_demotes_prose_h2_to_h3`.
    #[test]
    fn demotes_prose_h2_to_h3() {
        assert_eq!(demote_prose_headings("## 소제목\n본문\n## 둘"), "### 소제목\n본문\n### 둘");
    }

    /// `test_capture_draft_demote_preserves_h3_and_deeper`.
    #[test]
    fn demote_preserves_h3_and_deeper() {
        assert_eq!(demote_prose_headings("### 셋\n#### 넷\n##붙음\n # 들여씀"), "### 셋\n#### 넷\n##붙음\n # 들여씀");
    }

    /// `test_capture_draft_demote_skips_h2_inside_code_fence`.
    #[test]
    fn demote_skips_h2_inside_code_fence() {
        assert_eq!(demote_prose_headings("```sh\n## 주석\n```\n## 밖"), "```sh\n## 주석\n```\n### 밖");
    }

    /// `test_capture_draft_demote_skips_h2_inside_tilde_fence`.
    #[test]
    fn demote_skips_h2_inside_tilde_fence() {
        assert_eq!(demote_prose_headings("  ~~~~\n## 주석\n~~~\n## 밖"), "  ~~~~\n## 주석\n~~~\n### 밖");
    }

    /// `test_capture_draft_demote_mixed_fence_no_mistoggle` — 물결 울타리 안의 백틱 줄은 울타리를 닫지 않는다.
    #[test]
    fn demote_mixed_fence_no_mistoggle() {
        let prose = "~~~\n```\n## 안\n```\n## 아직 안\n~~~\n## 밖";
        assert_eq!(demote_prose_headings(prose), "~~~\n```\n## 안\n```\n## 아직 안\n~~~\n### 밖");
    }

    /// 머리말 바이트 — 따옴표 탈출, 흐름 꼴 covers(평범한 glob 은 Python 과 같은 바이트, `**` 시작만 따옴표, 다른 동작 18).
    #[test]
    fn frontmatter_bytes_and_flow_covers() {
        assert_eq!(
            draft_frontmatter("제목 \"x\" \\ y", "research", &strings(&["src/**", "a/*.py"]), "notes/x.md", "2026-12-11"),
            "title: \"제목 \\\"x\\\" \\\\ y\"\ntype: research\ncovers: [src/**, a/*.py]\nrepo: self\nderived: false\nstatus: draft\nupdated: 2026-12-11\nsource: \"notes/x.md\"\n"
        );
        assert!(draft_frontmatter("t", "guide", &strings(&["**/x.py"]), "s", "d").contains("covers: ['**/x.py']\n"));
        assert!(draft_frontmatter("t", "guide", &[], "s", "d").contains("covers: []\n"));
    }

    /// 본문 — 안내 블록은 제목 앞, covers 없음 자리 표시, 빈 출처 자리 표시.
    #[test]
    fn body_scaffold_bytes() {
        assert_eq!(
            draft_body("제목", &[], "  \n", ""),
            "# 제목\n\n## 한 줄\n<!-- TODO PM: 한 줄 요약 -->\n\n<!-- TODO PM: covers 글롭 (담당 코드) -->\n\n## 조사 결과\n<!-- TODO PM: 조사 prose (--source) -->\n\n## gotcha · 디버깅\n\n## 관련\n"
        );
        let body = draft_body("T", &strings(&["src/**"]), "## 결과\n본문\n", "\n<!-- 안내 -->\n");
        assert!(body.starts_with("<!-- 안내 -->\n\n# T\n\n## 한 줄\n"), "{body}");
        assert!(body.contains("## 조사 결과\n### 결과\n본문\n\n\n## gotcha"), "{body}");
        assert!(!body.contains("covers 글롭"));
    }
}
