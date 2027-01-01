//! wikilink·불안정 참조 lint 의 순수 판정 (Python `app/wikilink_lint.py` 의 정규식과 글).
//!
//! 엔진은 구조로 풀리는 참조(`[[ADR-N]]`·`[[T-…]]`·`[[idea-N]]`, 구조 폴더를 가리키는 경로 링크, ADR·idea 번호로 풀리는 숫자
//! 선두 wikilink)만 판정한다. 정규식 문자 종류는 regex crate 의 뜻 그대로다(공통 규칙).

use crate::lint_report::LintFinding;
use crate::markdown_text::strip_code;
use crate::ticket_rules::{is_valid_ticket_id, ticket_ids_in_name, IDEA_STATUS_DIRS, STATUS_DIRS};
use pm_pycompat::pyfmt::py_strip;
use regex::Regex;
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

pub const KIND_DANGLING: &str = "dangling-wikilink";
pub const KIND_DANGLING_SCAFFOLD: &str = "dangling-wikilink-scaffold";
pub const KIND_UNSTABLE: &str = "unstable-ref";
pub const KIND_UNSTABLE_ADVICE: &str = "unstable-ref-advice";

/// 어댑터 scaffold 경로 앞머리(`_SCAFFOLD_PATH_PREFIXES`).
pub const SCAFFOLD_PATH_PREFIXES: [&str; 4] = [".claude/agents/", ".claude/skills/", ".opencode/agents/", ".opencode/command/"];
/// 보이는 사용처 수.
const SHOWN_SOURCES: usize = 3;
/// 번호 표기 자릿수(`zfill(4)`).
const ID_DIGITS: usize = 4;
/// 권고를 면제하는 확정 복사본 경로 조각.
const RAW_SEGMENT: &str = "/raw/";

/// `_WIKILINK_RE` — `[[이름]]`·`[[이름|별칭]]` 의 이름(모순 lint 가 코드 지우기 없이 쓴다).
pub fn wikilink_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[([A-Za-z0-9_\s.\-]+?)(?:\|[^\]]+)?\]\]").expect("고정 정규식"))
}

fn md_link_target_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"\]\(\s*<?([^)>\s]+)>?(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*\)"#).expect("고정 정규식")
    })
}

fn struct_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let alternation = |items: &[&str]| items.iter().map(|item| regex::escape(item)).collect::<Vec<_>>().join("|");
        Regex::new(&format!(
            r"(?:^|/)(?:decisions/([^/]+\.md)|tickets/(?:{})/([^/]+\.md)|ideas/(?:{})/([^/]+\.md))\z",
            alternation(&STATUS_DIRS),
            alternation(&IDEA_STATUS_DIRS)
        ))
        .expect("상수로 만든 정규식")
    })
}

fn num_lead_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[(\d+)(?:-[^\]|]+)?(?:\|[^\]]+)?\]\]").expect("고정 정규식"))
}

fn adr_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\AADR-(\d+)\z").expect("고정 정규식"))
}

fn idea_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\Aidea-(\d+)\z").expect("고정 정규식"))
}

fn leading_digits_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A(\d+)").expect("고정 정규식"))
}

/// 번호 글의 앞 0 을 뗀 값(빈 값은 `0`).
fn normalized_number(digits: &str) -> String {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() { "0".to_string() } else { trimmed.to_string() }
}

/// `str.zfill(4)` — 숫자 글을 왼쪽 `0` 으로 채운다(글자 수 기준).
fn zfill(digits: &str) -> String {
    let count = digits.chars().count();
    if count >= ID_DIGITS { digits.to_string() } else { format!("{}{digits}", "0".repeat(ID_DIGITS - count)) }
}

/// 한 파일 글에서 찾은 링크 조각 — `strip_code` 한 번 뒤 세 정규식이 찾은 순서.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LinkFacts {
    /// `[[이름]]`·`[[이름|별칭]]` 의 다듬은 이름.
    pub names: Vec<String>,
    /// 경로 링크의 대상 글(다듬기 전).
    pub md_targets: Vec<String>,
    /// 숫자 선두 wikilink 의 (대괄호·별칭을 뗀 이름, 정규화 번호).
    pub num_lead: Vec<(String, String)>,
}

/// 파일 글 하나의 링크 조각.
pub fn link_facts(text: &str) -> LinkFacts {
    let prose = strip_code(text);
    let names = wikilink_re().captures_iter(&prose).map(|caps| py_strip(&caps[1]).to_string()).collect();
    let md_targets = md_link_target_re().captures_iter(&prose).map(|caps| caps[1].to_string()).collect();
    let num_lead = num_lead_re()
        .captures_iter(&prose)
        .map(|caps| {
            let whole = &caps[0];
            let inner = &whole[2..whole.len() - 2];
            let name = inner.split('|').next().expect("split 은 조각 하나 이상").to_string();
            (name, normalized_number(&caps[1]))
        })
        .collect();
    LinkFacts { names, md_targets, num_lead }
}

/// 구조 참조 wikilink 이름의 갈래.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructName {
    /// `ADR-N` (정규화 번호).
    Adr(String),
    /// 티켓 ID 문법.
    Ticket,
    /// `idea-N` (정규화 번호).
    Idea(String),
}

/// 이름이 구조 참조인가. 자유 어휘는 None(판정하지 않음).
pub fn struct_name(name: &str) -> Option<StructName> {
    if let Some(caps) = adr_name_re().captures(name) {
        return Some(StructName::Adr(normalized_number(&caps[1])));
    }
    if is_valid_ticket_id(name) {
        return Some(StructName::Ticket);
    }
    idea_name_re().captures(name).map(|caps| StructName::Idea(normalized_number(&caps[1])))
}

/// `_leading_num` — 파일 이름 앞 숫자의 정규화 번호.
pub fn leading_num(file_name: &str) -> Option<String> {
    leading_digits_re().captures(file_name).map(|caps| normalized_number(&caps[1]))
}

/// 구조 폴더를 가리키는 경로 링크의 파일 이름.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructPath {
    Decision(String),
    Ticket(String),
    Idea(String),
}

/// 경로 링크 대상 — 외부 주소(`://` 포함, `//` 시작)는 빼고 `#`·`?` 뒤를 자른 뒤 구조 경로를 찾는다.
pub fn struct_path(target: &str) -> Option<StructPath> {
    if target.contains("://") || target.starts_with("//") {
        return None;
    }
    let clean = target.split('#').next().unwrap_or("");
    let clean = clean.split('?').next().unwrap_or("");
    let caps = struct_path_re().captures(clean)?;
    if let Some(name) = caps.get(1) {
        return Some(StructPath::Decision(name.as_str().to_string()));
    }
    if let Some(name) = caps.get(2) {
        return Some(StructPath::Ticket(name.as_str().to_string()));
    }
    caps.get(3).map(|name| StructPath::Idea(name.as_str().to_string()))
}

/// `_is_scaffold_src` — 사용처(홈 기준 표시)가 어댑터 scaffold 아래인가.
pub fn is_scaffold_src(src: &str) -> bool {
    let norm = src.replace('\\', "/");
    SCAFFOLD_PATH_PREFIXES.iter().any(|prefix| norm.starts_with(prefix))
}

/// 사용처를 적는 글의 머리.
const SOURCES_HEAD: &str = "사용처: ";

/// 사용처 앞 3개와 `(외 N개)`.
pub fn shown_sources(srcs: &[String]) -> String {
    let shown = srcs.iter().take(SHOWN_SOURCES).cloned().collect::<Vec<_>>().join(", ");
    if srcs.len() > SHOWN_SOURCES { format!("{shown} (외 {}개)", srcs.len() - SHOWN_SOURCES) } else { shown }
}

/// `shown_sources` 의 글에 이름이 나온 사용처(`/` 경로).
pub fn sources_of(detail: &str) -> Vec<String> {
    let shown = detail.rsplit_once(SOURCES_HEAD).map_or("", |(_, shown)| shown);
    let shown = shown.rsplit_once(" (외 ").map_or(shown, |(names, _)| names);
    shown.split(", ").filter(|name| !name.is_empty()).map(|name| name.replace('\\', "/")).collect()
}

/// dangling wikilink 한 건 — 티켓이 아니고 사용처가 모두 scaffold 면 권고 종류.
pub fn dangling_finding(name: &str, is_ticket: bool, srcs: &[String]) -> LintFinding {
    let shown = shown_sources(srcs);
    if !is_ticket && srcs.iter().all(|src| is_scaffold_src(src)) {
        return LintFinding::new(
            name,
            KIND_DANGLING_SCAFFOLD,
            format!("[[{name}]] 대상 파일 없음 (어댑터 scaffold 참조 · 채택자 decisions/ 에 framework ADR 부재 = 정상) · 사용처: {shown}"),
        );
    }
    LintFinding::new(name, KIND_DANGLING, format!("[[{name}]] 대상 파일 없음 · {SOURCES_HEAD}{shown}"))
}

/// 권고(dangling 아님)를 면제하는 사용처인가 — 확정 복사본(`raw/`) 아래.
pub fn advice_exempt(src: &str) -> bool {
    format!("/{}", src.replace('\\', "/")).contains(RAW_SEGMENT)
}

/// 경로 링크의 불안정 참조 글 — `(이름, dangling, 글)`. ADR·idea 는 파일 이름 앞 번호가 없으면 None.
pub fn struct_path_detail(path: &StructPath, exists: bool) -> Option<(String, bool, String)> {
    let dangling = !exists;
    Some(match path {
        StructPath::Decision(file) => {
            let num = zfill(&leading_num(file)?);
            let detail = if dangling {
                format!("decisions/{file} 실재 안 함 (슬러그 링크 dangling) → [[ADR-{num}]] 로 교체")
            } else {
                format!("decisions/{file} 슬러그 경로 링크 (환각 취약) → [[ADR-{num}]] 권고")
            };
            (file.clone(), dangling, detail)
        }
        StructPath::Ticket(file) => {
            // 제목이 숫자로 끝나 번호가 갈리면 바꿀 글을 적지 않는다.
            let tid = match ticket_ids_in_name(file).as_slice() {
                [id] => Some(id.clone()),
                _ => None,
            };
            let detail = match (dangling, tid) {
                (true, Some(tid)) => format!("tickets/.../{file} 실재 안 함 (슬러그 링크 dangling) → [[{tid}]] 로 교체"),
                (true, None) => format!("tickets/.../{file} 실재 안 함 (슬러그 링크 dangling)"),
                (false, Some(tid)) => format!("tickets/.../{file} 슬러그 경로 링크 (환각 취약) → [[{tid}]] 권고"),
                (false, None) => format!("tickets/.../{file} 슬러그 경로 링크 (환각 취약)"),
            };
            (file.clone(), dangling, detail)
        }
        StructPath::Idea(file) => {
            let num = zfill(&leading_num(file)?);
            let detail = if dangling {
                format!("ideas/.../{file} 실재 안 함 (슬러그 링크 dangling) → [[idea-{num}]] 로 교체")
            } else {
                format!("ideas/.../{file} 슬러그 경로 링크 (환각 취약) → [[idea-{num}]] 권고")
            };
            (file.clone(), dangling, detail)
        }
    })
}

/// 숫자 선두 wikilink 의 권고 글 — ADR 번호가 먼저, 다음 idea 번호. 어느 쪽으로도 풀리지 않으면 None.
pub fn num_lead_detail(name: &str, num: &str, adr_exists: bool, idea_exists: bool) -> Option<String> {
    let padded = zfill(num);
    if adr_exists {
        return Some(format!("[[{name}]] 숫자선두 슬러그형 → canonical [[ADR-{padded}]] 권고"));
    }
    idea_exists.then(|| format!("[[{name}]] 숫자선두 슬러그형 → canonical [[idea-{padded}]] 권고"))
}

/// 불안정 참조 묶음 하나의 finding.
pub fn unstable_finding(name: &str, dangling: bool, detail: &str, srcs: &[String]) -> LintFinding {
    let kind = if dangling { KIND_UNSTABLE } else { KIND_UNSTABLE_ADVICE };
    LintFinding::new(name, kind, format!("{detail} · 사용처: {}", shown_sources(srcs)))
}

/// 실재하는 구조 참조 대상(`_resolve_wikilink_targets`) — 티켓 ID 글, ADR 번호, idea 번호(정규화).
#[derive(Debug, Clone, Default)]
pub struct Targets {
    pub ticket_ids: BTreeSet<String>,
    pub adr_nums: BTreeSet<String>,
    pub idea_nums: BTreeSet<String>,
}

/// 대상 파일 하나 — 사용처 표시와 링크 조각.
#[derive(Debug, Clone)]
pub struct FileLinks {
    pub src: String,
    pub facts: LinkFacts,
}

/// `lint_wikilinks` 의 모으기 — 풀리지 않는 구조 참조를 이름 정렬로, 사용처는 처음 나온 순서(중복 없음).
pub fn dangling_findings(files: &[FileLinks], targets: &Targets) -> Vec<LintFinding> {
    let mut dangling: Vec<(String, bool, Vec<String>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for file in files {
        for name in &file.facts.names {
            let (ok, is_ticket) = match struct_name(name) {
                Some(StructName::Adr(num)) => (targets.adr_nums.contains(&num), false),
                Some(StructName::Ticket) => (targets.ticket_ids.contains(name), true),
                Some(StructName::Idea(num)) => (targets.idea_nums.contains(&num), false),
                None => continue,
            };
            if ok {
                continue;
            }
            let at = *index.entry(name.clone()).or_insert_with(|| {
                dangling.push((name.clone(), is_ticket, Vec::new()));
                dangling.len() - 1
            });
            let srcs = &mut dangling[at].2;
            if !srcs.contains(&file.src) {
                srcs.push(file.src.clone());
            }
        }
    }
    dangling.sort_by(|a, b| a.0.cmp(&b.0));
    dangling.iter().map(|(name, is_ticket, srcs)| dangling_finding(name, *is_ticket, srcs)).collect()
}

/// `lint_unstable_refs` 의 모으기 — 경로 링크(`exists` 로 실재를 본다)와 숫자 선두 wikilink. (이름, dangling) 정렬 순서로,
/// 같은 묶음은 처음 글을 지킨다. 권고는 확정 복사본(`raw/`) 사용처에서 뺀다.
pub fn unstable_findings<E>(
    files: &[FileLinks],
    targets: &Targets,
    mut exists: impl FnMut(&StructPath) -> Result<bool, E>,
) -> Result<Vec<LintFinding>, E> {
    let mut found: Vec<((String, bool), String, Vec<String>)> = Vec::new();
    let mut index: HashMap<(String, bool), usize> = HashMap::new();
    let mut record = |name: String, dangling: bool, detail: String, src: &str| {
        if !dangling && advice_exempt(src) {
            return;
        }
        let key = (name, dangling);
        let at = *index.entry(key.clone()).or_insert_with(|| {
            found.push((key, detail, Vec::new()));
            found.len() - 1
        });
        let srcs = &mut found[at].2;
        if !srcs.iter().any(|known| known == src) {
            srcs.push(src.to_string());
        }
    };
    for file in files {
        for target in &file.facts.md_targets {
            let Some(path) = struct_path(target) else { continue };
            // 번호 없는 ADR·idea 파일 이름은 실재를 보기 전에 빠진다(Python 차례).
            if let StructPath::Decision(name) | StructPath::Idea(name) = &path {
                if leading_num(name).is_none() {
                    continue;
                }
            }
            if let Some((name, dangling, detail)) = struct_path_detail(&path, exists(&path)?) {
                record(name, dangling, detail, &file.src);
            }
        }
        for (name, num) in &file.facts.num_lead {
            if let Some(detail) = num_lead_detail(name, num, targets.adr_nums.contains(num), targets.idea_nums.contains(num)) {
                record(name.clone(), false, detail, &file.src);
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found.iter().map(|((name, dangling), detail, srcs)| unstable_finding(name, *dangling, detail, srcs)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 번호가 갈리는 이름이면 바꿀 글을 지어내지 않는다.
    #[test]
    fn a_link_to_a_name_that_reads_two_ways_names_no_number() {
        for (file, shown) in [("T-0008-x.md", true), ("T-0008-phase-2.md", false)] {
            let (_, _, said) = struct_path_detail(&StructPath::Ticket(file.to_string()), true).unwrap();
            assert_eq!(said.contains("[[T-0008]] 권고"), shown, "{said}");
            assert!(shown || !said.contains("[["), "{said}");
        }
    }

    /// 정규식 `\s` 는 regex crate 의 뜻이라 U+001F 는 공백이 아니다(Python 은 공백, 다른 동작 16).
    #[test]
    fn unit_separator_is_not_whitespace_in_link_names() {
        assert!(link_facts("[[ADR-1\x1f]]").names.is_empty());
        assert_eq!(crate::wiki_lint::as_id_list(Some(&pm_pycompat::pyyaml::Value::Str("ADR-1\x1fADR-2".into()))), ["ADR-1\x1fADR-2"]);
    }
}
