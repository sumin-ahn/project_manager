//! ADR 문서 꼴 규칙 (Python `domain/adr_rules.py`).
//!
//! ADR 번호·파일 이름·slug 검사, 새 ADR 머리말과 본문 양식, 개정 대상 ADR 의 수명 back-ref, `decisions/README.md` 색인 표 고침을
//! 둔다. Python 판과 다른 곳(R5-02 설계 10장): README 규칙이 맞지 않으면 경고 뒤 원문이 아니라
//! `ReadmeRuleError`(쓰기 전 엔진 오류, 다른 동작 1)이고, ADR 행이 없는 표에는 자리 표시 행을 바꿔 넣거나 구분 줄 바로 뒤에 넣는다
//! (Python 은 Accepted 에는 넣지 않고 옮긴 행은 절 끝 표 밖에 넣는다, 다른 동작 2).

use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_strip};
use pm_pycompat::pyyaml::{safe_dump_flow, Value};
use regex::Regex;
use std::sync::OnceLock;

/// 개정 동사(`refines` 는 대상이 바뀌지 않아 back-ref 대상이 아니다).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleVerb {
    Amends,
    Supersedes,
}

impl LifecycleVerb {
    /// 대상에 쓰는 (status, back-ref 칸).
    fn target_fields(self) -> (&'static str, &'static str) {
        match self {
            LifecycleVerb::Amends => ("amended", "amended_by"),
            LifecycleVerb::Supersedes => ("superseded", "superseded_by"),
        }
    }

    /// README 에서 옮겨 갈 절 이름.
    fn readme_section(self) -> &'static str {
        match self {
            LifecycleVerb::Amends => "Amended",
            LifecycleVerb::Supersedes => "Superseded",
        }
    }
}

/// 새 ADR 의 머리말 값.
pub struct AdrMeta<'a> {
    pub title: &'a str,
    /// 한 줄 요약. 본문 머리와 개정한 결정의 색인 칸에 든다.
    pub summary: &'a str,
    pub scope: &'a str,
    pub author: &'a str,
    pub date: &'a str,
    pub status: &'a str,
    pub amends: &'a [u64],
    pub supersedes: &'a [u64],
    pub refines: &'a [u64],
    pub related: &'a [String],
    pub tags: &'a [String],
}

/// README 색인 규칙이 맞지 않음 — 쓰기 전에 발행을 멈추는 글.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadmeRuleError(pub String);

/// README 의 Accepted 절 이름.
const ACCEPTED: &str = "Accepted";
/// ADR 행이 없는 표의 자리 표시 행 머리(출하 README 의 `| — | *(…)* | | |`).
const PLACEHOLDER_ROW_PREFIX: &str = "| — |";
/// 발행을 멈추는 README 규칙 글의 꼬리.
const STOP_TAIL: &str = "발행 중단";

/// `ADR-{n:04}`.
pub fn adr_id(n: u64) -> String {
    format!("ADR-{n:04}")
}

fn adr_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\A(?:ADR-)?0*([0-9]+)\z").expect("고정 정규식"))
}

/// `parse_adr_num(token)` — `ADR-NNNN`(대소문자 무시)·숫자만(앞 0 무관)을 번호로. 틀리면 Python `ValueError` 글. ASCII 숫자만 읽고
/// `u64` 를 넘는 번호도 형식 오류다(Python 은 유니코드 숫자와 큰 정수를 받는다).
pub fn parse_adr_num(token: &str) -> Result<u64, String> {
    let malformed = || format!("ADR id 형식 어긋남: {} (기대 'ADR-NNNN' 또는 정수)", py_repr_str(token));
    let found = adr_id_re().captures(py_strip(token)).ok_or_else(malformed)?;
    found[1].parse::<u64>().map_err(|_| malformed())
}

fn slug_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9][a-z0-9_-]*\z").expect("고정 정규식"))
}

/// `validate_slug(slug)` — 파일 이름 마디로 안전한 slug(영문 소문자·숫자로 시작, 소문자·숫자·`-`·`_`). 틀리면 Python `ValueError` 글.
/// 끝 줄바꿈 하나가 붙은 slug 도 형식 어긋남이다(Python 은 `$` 가 끝 줄바꿈 앞에서 맞아 이름에 줄바꿈이 든 파일을 만든다, 다른 동작 28).
pub fn validate_slug(slug: &str) -> Result<(), String> {
    if slug.is_empty() || py_strip(slug).is_empty() {
        return Err("slug 빈 값(공백 포함) — `NNNN-<slug>.md` 파일명 컴포넌트 필수".to_string());
    }
    if !slug_re().is_match(slug) {
        return Err(format!(
            "slug '{slug}' 형식 어긋남 — 영문 소문자로 시작·소문자/숫자/하이픈/언더스코어만 \
(path separator·`..`·공백·선행 `.`·대문자·dot·특수문자 불가·파일 주입/traversal 방지)"
        ));
    }
    Ok(())
}

/// `_yaml_value(val)` — `safe_dump(val, allow_unicode=True, default_flow_style=True)` 를 앞뒤 공백을 떼고, 문서 끝 표지 `...` 를 뗀다.
pub fn yaml_value(value: &Value) -> String {
    let dumped = safe_dump_flow(value);
    let dumped = py_strip(&dumped);
    match dumped.strip_suffix("...") {
        Some(rest) => py_strip(rest).to_string(),
        None => dumped.to_string(),
    }
}

fn string_list(items: &[String]) -> Value {
    Value::Seq(items.iter().map(|item| Value::Str(item.clone())).collect())
}

/// `build_frontmatter(...)` — 개정 줄(amends → supersedes → refines)과 related(개정 대상 먼저, 빈 글·중복 제외).
pub fn build_frontmatter(meta: &AdrMeta) -> String {
    let mut lifecycle = String::new();
    let mut auto_related: Vec<String> = Vec::new();
    for (verb, nums) in [("amends", meta.amends), ("supersedes", meta.supersedes), ("refines", meta.refines)] {
        if nums.is_empty() {
            continue;
        }
        let ids: Vec<String> = nums.iter().map(|n| adr_id(*n)).collect();
        lifecycle.push_str(&format!("{verb}: {}\n", yaml_value(&string_list(&ids))));
        auto_related.extend(ids);
    }
    let mut related: Vec<String> = Vec::new();
    for item in auto_related.iter().chain(meta.related) {
        if !item.is_empty() && !related.contains(item) {
            related.push(item.clone());
        }
    }
    format!(
        "---\ntitle: {}\ncreated: {date}\nupdated: {date}\nauthor: {}\ntype: decision\nstatus: {}\nscope: {}\n{lifecycle}related: {}\ntags: {}\n---\n",
        yaml_value(&Value::Str(meta.title.to_string())),
        yaml_value(&Value::Str(meta.author.to_string())),
        meta.status,
        meta.scope,
        yaml_value(&string_list(&related)),
        yaml_value(&string_list(meta.tags)),
        date = meta.date,
    )
}

/// 새 ADR 의 본문 절. 파일에서 채운다.
pub const BODY_SECTIONS: [&str; 4] = ["Context", "Decision", "Consequences", "References"];

/// 요약으로 쓸 수 없는 까닭. 색인 표의 칸이라 줄바꿈과 `|` 를 받지 않는다.
pub fn summary_problem(summary: &str) -> Option<String> {
    if summary.trim().is_empty() {
        return Some("요약이 없다. `--summary '<무엇을 왜 정했는가 한 줄>'`".to_string());
    }
    summary.contains(['\n', '\r', '|']).then(|| "요약은 줄바꿈과 `|` 가 없는 한 줄이다. 색인 표의 칸에 든다".to_string())
}

/// `build_adr_file(...)` — 머리말, 제목(원문 그대로), 요약, 제목만 있는 네 절.
pub fn build_adr_file(number: u64, meta: &AdrMeta) -> String {
    format!(
        "{}\n# {} — {}\n\n> {}\n{}",
        build_frontmatter(meta),
        adr_id(number),
        meta.title,
        meta.summary,
        BODY_SECTIONS.map(|section| format!("\n## {section}\n")).concat()
    )
}

/// `NNNN-<slug>.md`.
pub fn adr_filename(number: u64, slug: &str) -> String {
    format!("{number:04}-{slug}.md")
}

/// `_split_frontmatter(text)` — `---\n` 로 시작하고 처음 `\n---\n` 까지의 머리말 안쪽과 `---\n…` 나머지.
fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let after = text.strip_prefix("---\n")?;
    let end = after.find("\n---\n")?;
    Some((&after[..end], &after[end + 1..]))
}

/// `_parse_flow_list_value(line, field)` — `field: [a, b]` 또는 `field: a, b` 의 값들.
fn flow_list_values(line: &str) -> Vec<String> {
    let value = line.split_once(':').map_or("", |(_, rest)| rest);
    let value = py_strip(py_strip(value).trim_matches(['[', ']']));
    value.split(|c: char| c == ',' || py_isspace(c)).map(py_strip).filter(|part| !part.is_empty()).map(str::to_string).collect()
}

/// 줄이 `<키>:` 로 시작하는가(Python `re.match(rf"^{key}:\s*", line)`).
fn starts_key(line: &str, key: &str) -> bool {
    line.strip_prefix(key).is_some_and(|rest| rest.starts_with(':'))
}

/// `apply_lifecycle_backref(target_text, new_id, verb)` — 머리말의 첫 `status:` 를 바꾸고 back-ref 칸에 새 ID 를 덧붙이거나 status 줄
/// 바로 뒤(없으면 머리말 끝)에 넣은 글. 머리말이 없거나 닫히지 않으면 None(Python 은 원문을 돌려준다).
pub fn apply_lifecycle_backref(target_text: &str, new_id: &str, verb: LifecycleVerb) -> Option<String> {
    let (want_status, back_field) = verb.target_fields();
    let (fm_body, rest) = split_frontmatter(target_text)?;
    let mut lines: Vec<String> = fm_body.split('\n').map(str::to_string).collect();
    let status_index = lines.iter().position(|line| starts_key(line, "status"));
    if let Some(index) = status_index {
        lines[index] = format!("status: {want_status}");
    }
    match lines.iter().position(|line| starts_key(line, back_field)) {
        Some(index) => {
            let mut existing = flow_list_values(&lines[index]);
            if !existing.iter().any(|item| item == new_id) {
                existing.push(new_id.to_string());
            }
            lines[index] = format!("{back_field}: [{}]", existing.join(", "));
        }
        None => {
            let at = status_index.map_or(lines.len(), |index| index + 1);
            lines.insert(at, format!("{back_field}: [{new_id}]"));
        }
    }
    Some(format!("---\n{}\n{rest}", lines.join("\n")))
}

fn any_h2_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A##\s+").expect("고정 정규식"))
}

fn table_row_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A\|\s*\[([0-9]{3,4})\]").expect("고정 정규식"))
}

/// `^##\s+<이름>\b`(대소문자 무시).
fn section_header_re(name: &str) -> Regex {
    Regex::new(&format!(r"(?i)\A##\s+{}\b", regex::escape(name))).expect("절 이름으로 만든 정규식")
}

/// `_section_bounds(lines, header_re)` — 머리 줄과 다음 `## ` 머리 앞(없으면 끝).
fn section_bounds(lines: &[String], name: &str) -> Option<(usize, usize)> {
    let header = section_header_re(name);
    let start = lines.iter().position(|line| header.is_match(line))?;
    let end = (start + 1..lines.len()).find(|&index| any_h2_re().is_match(&lines[index])).unwrap_or(lines.len());
    Some((start, end))
}

/// ADR 행의 번호(`| [NNNN]` 꼴만).
fn row_number(line: &str) -> Option<u64> {
    table_row_re().captures(line).and_then(|found| found[1].parse().ok())
}

/// 표 구분 줄 — `|` 로 시작하고 `|`·`-`·`:`·빈칸만, `-` 가 하나 이상.
fn is_separator_line(line: &str) -> bool {
    line.starts_with('|') && line.contains('-') && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

/// 절 안에 행을 넣을 자리(줄 번호, 자리 표시 행을 바꾸는가). ADR 행이 있으면 마지막 ADR 행 뒤, 없으면 구분 줄 바로 뒤의 자리 표시
/// 행 또는 구분 줄 바로 뒤. 구분 줄도 없으면 None.
fn insert_place(lines: &[String], start: usize, end: usize) -> Option<(usize, bool)> {
    if let Some(last) = (start..end).rev().find(|&index| row_number(&lines[index]).is_some()) {
        return Some((last + 1, false));
    }
    let separator = (start..end).find(|&index| is_separator_line(&lines[index]))?;
    let next = separator + 1;
    let placeholder = next < end && lines[next].starts_with(PLACEHOLDER_ROW_PREFIX);
    Some((next, placeholder))
}

/// 절에 행을 넣는다(자리 표시 행이면 바꾼다).
fn place_row(lines: &mut Vec<String>, name: &str, row: String) -> Result<(), ReadmeRuleError> {
    let (start, end) = section_bounds(lines, name).ok_or_else(|| missing_section(name))?;
    let (at, replace) =
        insert_place(lines, start, end).ok_or_else(|| ReadmeRuleError(format!("README {name} 표를 못 찾음 — {STOP_TAIL}")))?;
    if replace {
        lines[at] = row;
    } else {
        lines.insert(at, row);
    }
    Ok(())
}

/// 개정 대상 절이 없을 때의 손 마무리 안내(티켓 결정 PM 판단 1 — 출하 README 에는 Superseded 절이 없다).
fn add_section_hint(section: &str) -> String {
    format!("README 에 `## {section}` 절과 표(머리 줄·구분 줄)를 더한 뒤 다시 실행하라.")
}

fn missing_section(name: &str) -> ReadmeRuleError {
    ReadmeRuleError(format!("README 에 {name} 섹션을 못 찾음 — {STOP_TAIL}"))
}

/// `_row_cells(row)` — 앞뒤 공백과 `|` 를 떼고 `|` 로 나눈 칸(칸마다 앞뒤 공백 뗌).
fn row_cells(row: &str) -> Vec<String> {
    py_strip(row).trim_matches('|').split('|').map(|cell| py_strip(cell).to_string()).collect()
}

fn lines_of(text: &str) -> Vec<String> {
    text.split('\n').map(str::to_string).collect()
}

/// `insert_accepted_row(...)` — Accepted 표에 새 ADR 행 `| [NNNN](NNNN-slug.md) | 제목 | 날짜 | tags |` 를 넣은 글.
pub fn insert_accepted_row(text: &str, number: u64, slug: &str, title: &str, date: &str, tags: &[String]) -> Result<String, ReadmeRuleError> {
    let mut lines = lines_of(text);
    let row = format!("| [{number:04}]({}) | {title} | {date} | {} |", adr_filename(number, slug), tags.join(", "));
    place_row(&mut lines, ACCEPTED, row)?;
    Ok(lines.join("\n"))
}

/// `move_or_append_backref_row(...)` — 개정 대상 행을 Accepted 에서 Amended·Superseded 표로 옮기거나, 이미 그 표에 있으면 셋째 칸에
/// `·[[새 ID]]`, 넷째 칸에 `; <요약>` 을 덧붙인 글.
pub fn move_or_append_backref_row(text: &str, target: u64, new_id: &str, verb: LifecycleVerb, summary: &str) -> Result<String, ReadmeRuleError> {
    let section = verb.readme_section();
    let target_id = adr_id(target);
    let link_ref = format!("[[{new_id}]]");
    let mut lines = lines_of(text);
    let (start, end) = section_bounds(&lines, section)
        .ok_or_else(|| ReadmeRuleError(format!("README 에 {section} 섹션을 못 찾음 — 대상 {target_id} 이동 불가, {STOP_TAIL}. {}", add_section_hint(section))))?;
    if let Some(index) = (start..end).find(|&index| row_number(&lines[index]) == Some(target)) {
        let mut cells = row_cells(&lines[index]);
        if cells.len() < 3 {
            return Err(ReadmeRuleError(format!("README {section} 표의 {target_id} 행 파싱 실패 — {STOP_TAIL}")));
        }
        if !cells[2].contains(&link_ref) {
            cells[2] = format!("{}·{link_ref}", cells[2]);
            match cells.get_mut(3).filter(|cell| !cell.is_empty()) {
                Some(cell) => *cell = format!("{cell}; {summary}"),
                None => {
                    cells.truncate(3);
                    cells.push(summary.to_string());
                }
            }
            lines[index] = format!("| {} |", cells.join(" | "));
        }
        return Ok(lines.join("\n"));
    }
    let (start, end) = section_bounds(&lines, ACCEPTED)
        .ok_or_else(|| ReadmeRuleError(format!("README Accepted 섹션 부재 — 대상 {target_id} 이동 불가, {STOP_TAIL}")))?;
    let index = (start..end)
        .find(|&index| row_number(&lines[index]) == Some(target))
        .ok_or_else(|| ReadmeRuleError(format!("README Accepted 표에서 {target_id} 행을 못 찾음 — {STOP_TAIL}")))?;
    let cells = row_cells(&lines[index]);
    if cells.len() < 2 {
        return Err(ReadmeRuleError(format!("README {target_id} 행 파싱 실패 — {STOP_TAIL}")));
    }
    let row = format!("| {} | {} | {link_ref} | {summary} |", cells[0], cells[1]);
    lines.remove(index);
    place_row(&mut lines, section, row)?;
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_adr.py` 의 규칙 시험(40~372행)과 다른 동작 1·2 의 단위 시험.
    use super::*;
    use pm_pycompat::pyyaml::safe_load;

    fn meta<'a>(title: &'a str, amends: &'a [u64], supersedes: &'a [u64], refines: &'a [u64], related: &'a [String], tags: &'a [String]) -> AdrMeta<'a> {
        AdrMeta { title, summary: "요약 한 줄", scope: "internal-process", author: "me/main", date: "2026-07-19", status: "accepted", amends, supersedes, refines, related, tags }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    const README: &str = "# Decisions\n\n## Accepted (live)\n\n| # | Title | Date | Tags |\n|---|---|---|---|\n\
| [0001](0001-a.md) | A | 2026-01-01 | x |\n| [0002](0002-b.md) | B | 2026-01-02 | y |\n\n## Amended (유효)\n\n\
| # | Title | amended_by | 무엇 |\n|---|---|---|---|\n| [0003](0003-c.md) | C | [[ADR-0004]] | 요약 |\n\n## Superseded (대체됨)\n\n\
| # | Title | superseded_by | 무엇 |\n|---|---|---|---|\n\n## 절차\n\n본문\n";

    /// `test_adr_id_zero_pads`.
    #[test]
    fn adr_id_zero_pads() {
        assert_eq!(adr_id(7), "ADR-0007");
        assert_eq!(adr_id(62), "ADR-0062");
        assert_eq!(adr_id(12345), "ADR-12345");
    }

    /// `test_parse_adr_num_accepts_variants` — 소문자 접두·앞 0·공백, 틀린 꼴과 자리 넘침은 Python 글의 오류.
    #[test]
    fn parse_adr_num_accepts_variants() {
        for (token, want) in [("ADR-0062", 62), ("adr-62", 62), ("62", 62), ("0062", 62), (" ADR-7 ", 7), ("ADR-0000", 0), ("ADR-12345", 12345)] {
            assert_eq!(parse_adr_num(token), Ok(want), "{token:?}");
        }
        assert_eq!(parse_adr_num("X-1"), Err("ADR id 형식 어긋남: 'X-1' (기대 'ADR-NNNN' 또는 정수)".to_string()));
        for bad in ["", "ADR-", "ADR-x", "ADR-1a", "99999999999999999999999", "ADR-١"] {
            assert!(parse_adr_num(bad).is_err(), "{bad:?}");
        }
    }

    /// `test_validate_slug_accepts_valid`.
    #[test]
    fn validate_slug_accepts_valid() {
        for slug in ["a", "my-slug", "my_slug", "v2-thing", "9lives", "a-b_c-1"] {
            assert_eq!(validate_slug(slug), Ok(()), "{slug}");
        }
    }

    /// `test_validate_slug_rejects_dangerous`.
    #[test]
    fn validate_slug_rejects_dangerous() {
        for slug in ["../x", "a/b", "a\\b", "a b", ".hidden", "A", "a.b", "-a", "_a", "가", "abc\n", "abc\r\n"] {
            let error = validate_slug(slug).unwrap_err();
            assert!(error.starts_with(&format!("slug '{slug}' 형식 어긋남 — ")), "{error}");
        }
        for blank in ["", " ", "\t"] {
            assert_eq!(validate_slug(blank), Err("slug 빈 값(공백 포함) — `NNNN-<slug>.md` 파일명 컴포넌트 필수".to_string()));
        }
    }

    /// `test_build_frontmatter_lifecycle_and_related_merge` — 개정 줄 차례와 related 의 대상 먼저·중복 제외.
    #[test]
    fn build_frontmatter_lifecycle_and_related_merge() {
        let related = strings(&["ADR-0002", "T-0001", ""]);
        let tags = strings(&["v1", "adr"]);
        let fm = build_frontmatter(&meta("제목", &[2], &[3], &[4], &related, &tags));
        assert_eq!(
            fm,
            "---\ntitle: 제목\ncreated: 2026-07-19\nupdated: 2026-07-19\nauthor: me/main\ntype: decision\nstatus: accepted\nscope: internal-process\n\
amends: [ADR-0002]\nsupersedes: [ADR-0003]\nrefines: [ADR-0004]\nrelated: [ADR-0002, ADR-0003, ADR-0004, T-0001]\ntags: [v1, adr]\n---\n"
        );
        let plain = build_frontmatter(&meta("x", &[], &[], &[], &[], &[]));
        assert!(plain.contains("scope: internal-process\nrelated: []\ntags: []\n---\n"), "{plain}");
    }

    /// `test_build_frontmatter_adversarial_title_roundtrips` — 특수 글자 제목·author·tags 가 YAML 로 다시 읽힌다.
    #[test]
    fn build_frontmatter_adversarial_title_roundtrips() {
        let tags = strings(&["a:b", "#x"]);
        for title in ["A: B #c 'q' \"d\"", "", "줄\n바꿈", "yes", "- 목록", &"아주 긴 제목 ".repeat(12)] {
            let fm = build_frontmatter(&AdrMeta { author: "x: y", ..meta(title, &[], &[], &[], &[], &tags) });
            let inner = fm.strip_prefix("---\n").unwrap().strip_suffix("---\n").unwrap();
            let loaded = safe_load(inner).unwrap();
            assert_eq!(loaded.get("title"), Some(&Value::Str(title.to_string())), "{fm}");
            assert_eq!(loaded.get("author"), Some(&Value::Str("x: y".into())));
            assert_eq!(loaded.get("tags"), Some(&Value::Seq(vec![Value::Str("a:b".into()), Value::Str("#x".into())])));
        }
        let fm = build_frontmatter(&meta("A: B #c 'q' \"d\"", &[], &[], &[], &[], &[]));
        assert!(fm.contains("title: 'A: B #c ''q'' \"d\"'\n"), "{fm}");
    }

    /// `test_build_adr_file_adversarial_title_parses_via_board` — 머리말이 YAML 매핑으로 읽히고 본문 제목 줄은 원문 그대로.
    #[test]
    fn build_adr_file_adversarial_title_parses_via_board() {
        let text = build_adr_file(5, &meta("A: B #c", &[], &[], &[], &[], &[]));
        let (fm, rest) = split_frontmatter(&text).unwrap();
        assert!(matches!(safe_load(fm).unwrap(), Value::Map(_)));
        assert!(rest.contains("\n# ADR-0005 — A: B #c\n"), "{rest}");
    }

    /// `test_build_adr_file_has_body_scaffold`.
    #[test]
    fn build_adr_file_has_body_scaffold() {
        let text = build_adr_file(12, &meta("제목", &[], &[], &[], &[], &[]));
        let body = text[text.find("\n---\n").unwrap() + 5..].to_string();
        assert_eq!(body, "\n# ADR-0012 — 제목\n\n> 요약 한 줄\n\n## Context\n\n## Decision\n\n## Consequences\n\n## References\n");
        assert_eq!(adr_filename(12, "my-slug"), "0012-my-slug.md");
    }

    /// `test_apply_lifecycle_backref_amends_inserts_field` — status 줄 바로 뒤에 넣고 본문은 그대로.
    #[test]
    fn apply_lifecycle_backref_amends_inserts_field() {
        let text = "---\ntitle: T\nstatus: accepted\nscope: x\n---\n\n# 본문\nstatus: 본문 줄\n";
        assert_eq!(
            apply_lifecycle_backref(text, "ADR-0009", LifecycleVerb::Amends).unwrap(),
            "---\ntitle: T\nstatus: amended\namended_by: [ADR-0009]\nscope: x\n---\n\n# 본문\nstatus: 본문 줄\n"
        );
        let no_status = "---\ntitle: T\n---\n본문\n";
        assert_eq!(apply_lifecycle_backref(no_status, "ADR-0009", LifecycleVerb::Amends).unwrap(), "---\ntitle: T\namended_by: [ADR-0009]\n---\n본문\n");
    }

    /// `test_apply_lifecycle_backref_supersedes`.
    #[test]
    fn apply_lifecycle_backref_supersedes() {
        let text = "---\nstatus: accepted\n---\n";
        assert_eq!(apply_lifecycle_backref(text, "ADR-0002", LifecycleVerb::Supersedes).unwrap(), "---\nstatus: superseded\nsuperseded_by: [ADR-0002]\n---\n");
    }

    /// `test_apply_lifecycle_backref_appends_to_existing_and_idempotent` — 있는 목록(`[a]`·`a, b` 꼴)에 덧붙이고 같은 ID 는 그대로.
    #[test]
    fn apply_lifecycle_backref_appends_to_existing_and_idempotent() {
        let text = "---\nstatus: amended\namended_by: [ADR-0003]\n---\n";
        let once = apply_lifecycle_backref(text, "ADR-0005", LifecycleVerb::Amends).unwrap();
        assert_eq!(once, "---\nstatus: amended\namended_by: [ADR-0003, ADR-0005]\n---\n");
        assert_eq!(apply_lifecycle_backref(&once, "ADR-0005", LifecycleVerb::Amends).unwrap(), once);
        let bare = "---\nstatus: amended\namended_by: ADR-0001, ADR-0002\n---\n";
        assert_eq!(
            apply_lifecycle_backref(bare, "ADR-0007", LifecycleVerb::Amends).unwrap(),
            "---\nstatus: amended\namended_by: [ADR-0001, ADR-0002, ADR-0007]\n---\n"
        );
    }

    /// `test_apply_lifecycle_backref_malformed_frontmatter_returns_original` 바꿔 옮김 — 머리말이 없거나 닫히지 않으면 None(부르는
    /// 쪽이 쓰기 전 엔진 오류로 끝낸다, 다른 동작 1).
    #[test]
    fn apply_lifecycle_backref_malformed_frontmatter_is_none() {
        for text in ["# 머리말 없음\n", "---\nstatus: accepted\n", "---status: x\n---\n", ""] {
            assert_eq!(apply_lifecycle_backref(text, "ADR-0002", LifecycleVerb::Amends), None, "{text:?}");
        }
    }

    /// `test_insert_accepted_row_appends` — 마지막 ADR 행 뒤.
    #[test]
    fn insert_accepted_row_appends() {
        let out = insert_accepted_row(README, 5, "new-one", "새 결정", "2026-07-19", &strings(&["a", "b"])).unwrap();
        assert!(out.contains("| [0002](0002-b.md) | B | 2026-01-02 | y |\n| [0005](0005-new-one.md) | 새 결정 | 2026-07-19 | a, b |\n\n## Amended"), "{out}");
        assert_eq!(out.matches('\n').count(), README.matches('\n').count() + 1);
    }

    /// `test_insert_accepted_row_no_section_failsoft` 바꿔 옮김 — 절·표가 없으면 쓰기 전 오류(다른 동작 1).
    #[test]
    fn insert_accepted_row_missing_section_or_table_is_error() {
        assert_eq!(
            insert_accepted_row("# 없음\n", 1, "s", "t", "d", &[]),
            Err(ReadmeRuleError("README 에 Accepted 섹션을 못 찾음 — 발행 중단".into()))
        );
        assert_eq!(
            insert_accepted_row("## Accepted\n\n표 없음\n", 1, "s", "t", "d", &[]),
            Err(ReadmeRuleError("README Accepted 표를 못 찾음 — 발행 중단".into()))
        );
    }

    /// 다른 동작 2 — 출하 README 의 자리 표시 행은 첫 행으로 바뀌고, 자리 표시 행이 없는 빈 표는 구분 줄 바로 뒤(표 안)에 넣는다.
    #[test]
    fn empty_table_replaces_placeholder_or_follows_separator() {
        let shipped = "## Accepted (live)\n\n| # | Title | Date | Tags |\n|---|---|---|---|\n| — | *(아직 없음)* | | |\n\n## Amended\n";
        assert_eq!(
            insert_accepted_row(shipped, 1, "first", "첫 결정", "2026-12-11", &[]).unwrap(),
            "## Accepted (live)\n\n| # | Title | Date | Tags |\n|---|---|---|---|\n| [0001](0001-first.md) | 첫 결정 | 2026-12-11 |  |\n\n## Amended\n"
        );
        let bare = "## Accepted\n\n| # | T | D | G |\n| --- | :-: | --- | --- |\n\n## Amended\n";
        assert_eq!(
            insert_accepted_row(bare, 2, "b", "B", "d", &strings(&["x"])).unwrap(),
            "## Accepted\n\n| # | T | D | G |\n| --- | :-: | --- | --- |\n| [0002](0002-b.md) | B | d | x |\n\n## Amended\n"
        );
    }

    /// `test_move_row_accepted_to_amended` — Accepted 에서 빼 Amended 마지막 ADR 행 뒤에.
    #[test]
    fn move_row_accepted_to_amended() {
        let out = move_or_append_backref_row(README, 1, "ADR-0009", LifecycleVerb::Amends, "바꿈").unwrap();
        assert!(!out.contains("| [0001](0001-a.md) | A | 2026-01-01 | x |"));
        assert!(out.contains("| [0003](0003-c.md) | C | [[ADR-0004]] | 요약 |\n| [0001](0001-a.md) | A | [[ADR-0009]] | 바꿈 |\n\n## Superseded"), "{out}");
    }

    /// `test_supersede_moves_to_superseded_table` — 행이 없는 Superseded 표는 구분 줄 바로 뒤(표 안, 다른 동작 2).
    #[test]
    fn supersede_moves_to_superseded_table() {
        let out = move_or_append_backref_row(README, 2, "ADR-0009", LifecycleVerb::Supersedes, "대체").unwrap();
        assert!(out.contains("| # | Title | superseded_by | 무엇 |\n|---|---|---|---|\n| [0002](0002-b.md) | B | [[ADR-0009]] | 대체 |\n\n## 절차"), "{out}");
    }

    /// `test_move_row_already_in_amended_appends_backref` — 셋째 칸에 `·[[새 ID]]`, 넷째 칸에 요약을 잇고, 두 번이면 그대로. 빈 넷째 칸은 채운다.
    #[test]
    fn move_row_already_in_amended_appends_backref() {
        let out = move_or_append_backref_row(README, 3, "ADR-0009", LifecycleVerb::Amends, "또 바꿈").unwrap();
        assert!(out.contains("| [0003](0003-c.md) | C | [[ADR-0004]]·[[ADR-0009]] | 요약; 또 바꿈 |"), "{out}");
        assert_eq!(move_or_append_backref_row(&out, 3, "ADR-0009", LifecycleVerb::Amends, "또 바꿈").unwrap(), out);
        let empty = README.replace("| [[ADR-0004]] | 요약 |", "| [[ADR-0004]] |  |");
        let filled = move_or_append_backref_row(&empty, 3, "ADR-0009", LifecycleVerb::Amends, "바꿈").unwrap();
        assert!(filled.contains("| [[ADR-0004]]·[[ADR-0009]] | 바꿈 |"), "{filled}");
    }

    /// `test_move_row_target_absent_failsoft` 바꿔 옮김 — 행·대상 절이 없으면 쓰기 전 오류(다른 동작 1·3).
    #[test]
    fn move_row_target_absent_is_error() {
        assert_eq!(
            move_or_append_backref_row(README, 99, "ADR-0100", LifecycleVerb::Amends, "x"),
            Err(ReadmeRuleError("README Accepted 표에서 ADR-0099 행을 못 찾음 — 발행 중단".into()))
        );
        let no_superseded = README.split("## Superseded").next().unwrap().to_string();
        assert_eq!(
            move_or_append_backref_row(&no_superseded, 1, "ADR-0100", LifecycleVerb::Supersedes, "x"),
            Err(ReadmeRuleError(
                "README 에 Superseded 섹션을 못 찾음 — 대상 ADR-0001 이동 불가, 발행 중단. README 에 `## Superseded` 절과 표(머리 줄·구분 줄)를 더한 뒤 다시 실행하라."
                    .into()
            ))
        );
    }

    /// 요약은 색인 표의 칸에 드는 한 줄이다.
    #[test]
    fn summary_is_one_table_cell() {
        assert_eq!(summary_problem("쿠폰은 30일 뒤 만료한다"), None);
        for bad in ["", "  ", "첫 줄\n둘째", "a | b"] {
            assert!(summary_problem(bad).is_some(), "{bad:?}");
        }
    }

    /// `yaml_value` — 글은 끝 표지를 떼고, 목록은 흐름 꼴(설계 7.3절).
    #[test]
    fn yaml_value_strips_document_end() {
        assert_eq!(yaml_value(&Value::Str("plain".into())), "plain");
        assert_eq!(yaml_value(&Value::Str("".into())), "''");
        assert_eq!(yaml_value(&Value::Str("줄\n바꿈".into())), "'줄\n\n  바꿈'");
        assert_eq!(yaml_value(&string_list(&strings(&["**/x.py", "src/**"]))), "['**/x.py', src/**]");
    }
}
