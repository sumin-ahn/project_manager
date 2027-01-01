//! ADR 문서 꼴 규칙 (Python `domain/adr_rules.py`).
//!
//! ADR 번호·파일 이름·slug 검사, 새 ADR 머리말과 본문 양식, 개정 대상 ADR 의 수명 back-ref, `decisions/README.md` 색인 표 고침을
//! 둔다. Python 판과 다른 곳(R5-02 설계 10장): README 규칙이 맞지 않으면 경고 뒤 원문이 아니라
//! `ReadmeRuleError`(쓰기 전 엔진 오류, 다른 동작 1)이고, ADR 행이 없는 표에는 자리 표시 행을 바꿔 넣거나 구분 줄 바로 뒤에 넣는다
//! (Python 은 Accepted 에는 넣지 않고 옮긴 행은 절 끝 표 밖에 넣는다, 다른 동작 2).

use crate::rename_rules::{front_block, set_front};
use crate::wiki_lint::as_id_list;
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::{safe_dump_flow, safe_load, Value};
use regex::Regex;
use std::sync::OnceLock;

/// 사용자의 확인을 받아 정하는 결정의 범위.
pub const MISSION: &str = "mission";
/// 결정이 지금 서 있는 자리를 정하는 칸. 물린 기록은 `status` 가 바뀐다.
const STANDING: [&str; 7] = ["status", "scope", "amends", "supersedes", "refines", "amended_by", "superseded_by"];

/// 두 머리말 사이에 미션 범위의 결정의 상태, 관계, 범위가 바뀌는가. 미션 범위가 되거나 벗어나는 것도 든다.
pub fn changes_mission(before: &Value, after: &Value) -> bool {
    [before, after].iter().any(|front| front.get("scope").and_then(Value::as_str) == Some(MISSION)) && STANDING.iter().any(|key| before.get(key) != after.get(key))
}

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

    /// 새 기록의 칸과 옵션의 이름.
    pub fn name(self) -> &'static str {
        match self {
            LifecycleVerb::Amends => "amends",
            LifecycleVerb::Supersedes => "supersedes",
        }
    }

    /// 대상의 back-ref 칸.
    pub fn back_field(self) -> &'static str {
        self.target_fields().1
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
/// 기록의 행이 있을 수 있는 표.
const TABLES: [&str; 3] = [ACCEPTED, "Amended", "Superseded"];
/// 넷째 칸에서 요약을 잇는 글.
const PIECE_JOINER: &str = "; ";
/// 쓰기 전에 멈추는 README 규칙 글의 꼬리.
const STOP_TAIL: &str = "바뀐 것 없음";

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
pub fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let after = text.strip_prefix("---\n")?;
    let end = after.find("\n---\n")?;
    Some((&after[..end], &after[end + 1..]))
}

/// 머리말의 칸 하나의 값. 칸이 없거나 그 칸을 YAML 로 읽지 못하면 None.
pub fn front_field(text: &str, key: &str) -> Option<Value> {
    let (from, to) = front_block(text, key)?;
    safe_load(&text[from..to]).ok()?.get(key).cloned()
}

/// 머리말의 목록 값. `[a, b]`, `a, b`, 줄마다 `- a` 를 모두 읽는다.
pub fn front_list(text: &str, key: &str) -> Vec<String> {
    as_id_list(front_field(text, key).as_ref())
}

/// `[a, b]` 꼴의 YAML 글.
pub fn flow_list(items: &[String]) -> String {
    yaml_value(&string_list(items))
}

/// 새 기록이 앞 기록을 바꾸는 관계 하나를 더하거나 뺀다.
pub struct Relation<'a> {
    pub verb: LifecycleVerb,
    pub add: bool,
    /// 바꾸는 쪽의 기록.
    pub id: &'a str,
    /// 바꾸는 쪽의 요약. 색인의 넷째 칸에 든다.
    pub summary: &'a str,
}

/// 관계 하나를 바꾼 대상의 글과 색인의 글. 상태는 남은 관계로 정하고, 색인의 행은 그 상태의 표 하나에만 있다. 셋째는 알릴 것이다.
pub fn change_relation(target_text: &str, index: &str, target: u64, relation: &Relation) -> Result<(String, String, Option<String>), ReadmeRuleError> {
    let target_id = adr_id(target);
    if relation.add && front_text(target_text, "status") == "deprecated" {
        return Err(ReadmeRuleError(format!("{target_id} 는 물린 기록이라 바꿀 수 없다 — {STOP_TAIL}")));
    }
    let changed = change_backref(target_text, relation).ok_or_else(|| ReadmeRuleError(format!("{target_id} frontmatter 파싱 실패 — {STOP_TAIL}")))?;
    let (index, note) = settle_row(index, target, &changed, relation)?;
    Ok((changed, index, note))
}

/// 대상의 머리말에서 `amended_by`, `superseded_by` 와 상태를 맞춘다. 머리말이 없거나 닫히지 않으면 None.
fn change_backref(target_text: &str, relation: &Relation) -> Option<String> {
    split_frontmatter(target_text)?;
    let back_field = relation.verb.back_field();
    let mut ids = front_list(target_text, back_field);
    ids.retain(|id| id != relation.id || relation.add);
    if relation.add && !ids.iter().any(|id| id == relation.id) {
        ids.push(relation.id.to_string());
    }
    let value = format!("[{}]", ids.join(", "));
    let text = set_front(target_text, back_field, (!ids.is_empty()).then_some(&value), &["status"]);
    let status = settled_verb(&text).map_or("accepted", |verb| verb.target_fields().0);
    Some(if front_block(&text, "status").is_some() { set_front(&text, "status", Some(status), &[]) } else { text })
}

/// 남은 관계가 정하는 상태. 없으면 None(`accepted`).
fn settled_verb(text: &str) -> Option<LifecycleVerb> {
    [LifecycleVerb::Supersedes, LifecycleVerb::Amends].into_iter().find(|verb| !front_list(text, verb.back_field()).is_empty())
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

/// 절에 행을 넣는다(자리 표시 행이면 바꾼다). 바뀐 기록의 절이 없으면 표와 함께 만든다(출하 색인에는 Superseded 절이 없다).
fn place_row(lines: &mut Vec<String>, name: &str, row: String) -> Result<(), ReadmeRuleError> {
    if section_bounds(lines, name).is_none() {
        add_section(lines, name)?;
    }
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

/// 있는 마지막 표의 절 바로 뒤에 빈 표를 둔다.
fn add_section(lines: &mut Vec<String>, name: &str) -> Result<(), ReadmeRuleError> {
    let (title, by, what) = match name {
        "Amended" => ("Amended (유효 · 후속이 일부 개정)", "amended_by", "무엇이 바뀌었나"),
        "Superseded" => ("Superseded (비권위 · 후속이 완전 대체)", "superseded_by", "무엇이 대체됐나"),
        _ => return Err(missing_section(name)),
    };
    let end = TABLES.iter().filter_map(|table| section_bounds(lines, table)).map(|(_, end)| end).max().ok_or_else(|| missing_section(ACCEPTED))?;
    let mut added = vec![format!("## {title}"), String::new(), format!("| # | Title | {by} | {what} |"), "|---|---|---|---|".to_string(), String::new()];
    if !lines[end - 1].is_empty() {
        added.insert(0, String::new());
    }
    lines.splice(end..end, added);
    Ok(())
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

/// 세 표에서 그 번호의 행. (표 이름, 줄 번호)이고 줄 차례다.
fn rows_of(lines: &[String], number: u64) -> Vec<(&'static str, usize)> {
    let rows = |table: &'static str| {
        let (start, end) = section_bounds(lines, table).unwrap_or_default();
        (start..end).filter(|&at| row_number(&lines[at]) == Some(number)).map(move |at| (table, at)).collect::<Vec<_>>()
    };
    let mut found: Vec<_> = TABLES.into_iter().flat_map(rows).collect();
    found.sort_by_key(|(_, at)| *at);
    found
}

fn row_line(cells: &[String]) -> String {
    format!("| {} |", cells.join(" | "))
}

/// 그 번호의 행에서 제목(표마다)과 태그(Accepted 표)를 바꾼 글.
pub fn update_row(text: &str, number: u64, title: Option<&str>, tags: Option<&[String]>) -> String {
    let mut lines = lines_of(text);
    for (table, at) in rows_of(&lines, number) {
        let mut cells = row_cells(&lines[at]);
        if let (Some(title), Some(cell)) = (title, cells.get_mut(1)) {
            *cell = title.to_string();
        }
        if let (Some(tags), ACCEPTED, Some(cell)) = (tags, table, cells.get_mut(3)) {
            *cell = tags.join(", ");
        }
        if cells != row_cells(&lines[at]) {
            lines[at] = row_line(&cells);
        }
    }
    lines.join("\n")
}

/// 그 번호의 행을 모두 뺀 글.
pub fn drop_row(text: &str, number: u64) -> String {
    let mut lines = lines_of(text);
    for (_, at) in rows_of(&lines, number).into_iter().rev() {
        lines.remove(at);
    }
    lines.join("\n")
}

/// 바꾼 기록의 옛 요약을 그것이 적힌 행의 넷째 칸에서 새 요약으로 바꾼 글.
pub fn update_summary(text: &str, number: u64, old: &str, new: &str) -> String {
    let mut lines = lines_of(text);
    for (_, at) in rows_of(&lines, number) {
        let mut cells = row_cells(&lines[at]);
        if let Some(cell) = cells.get_mut(3).and_then(|cell| replace_piece(cell, old, Some(new)).map(|new| (cell, new))) {
            *cell.0 = cell.1;
            lines[at] = row_line(&cells);
        }
    }
    lines.join("\n")
}

/// `; ` 로 이은 글에서 그 조각 하나를 바꾸거나 뺀다. 그런 조각이 없으면 None.
fn replace_piece(cell: &str, piece: &str, new: Option<&str>) -> Option<String> {
    let (wrapped, piece) = (format!("{PIECE_JOINER}{cell}{PIECE_JOINER}"), format!("{PIECE_JOINER}{piece}{PIECE_JOINER}"));
    let at = wrapped.find(&piece)?;
    let new = new.map_or(PIECE_JOINER.to_string(), |new| format!("{PIECE_JOINER}{new}{PIECE_JOINER}"));
    let out = format!("{}{new}{}", &wrapped[..at], &wrapped[at + piece.len()..]);
    Some(out.strip_prefix(PIECE_JOINER).and_then(|out| out.strip_suffix(PIECE_JOINER)).unwrap_or_default().to_string())
}

/// 대상의 행을 그 상태(`changed` 의 머리말)의 표 하나에 둔다. 있던 행은 세 표에서 모두 찾고, 둘이면 하나로 합친다. 넷째 칸에서는 그 기록의 요약만 더하고 뺀다.
fn settle_row(text: &str, target: u64, changed: &str, relation: &Relation) -> Result<(String, Option<String>), ReadmeRuleError> {
    let target_id = adr_id(target);
    let verb = settled_verb(changed);
    let section = verb.map_or(ACCEPTED, LifecycleVerb::readme_section);
    let mut lines = lines_of(text);
    let rows = rows_of(&lines, target);
    // 옮길 표에 있던 행이 먼저고, 없으면 바뀐 내용이 적힌 행(Accepted 가 아닌 표)이다.
    let (from, at) = *rows
        .iter()
        .min_by_key(|(table, _)| (*table != section, *table == ACCEPTED))
        .ok_or_else(|| ReadmeRuleError(format!("README 의 표에서 {target_id} 행을 못 찾음 — {STOP_TAIL}")))?;
    let mut cells = row_cells(&lines[at]);
    if cells.len() < 3 {
        return Err(ReadmeRuleError(format!("README {target_id} 행 파싱 실패 — {STOP_TAIL}")));
    }
    cells.resize(cells.len().max(4), String::new());
    // 바뀐 내용을 적은 행. 고른 행이 Accepted 의 것이면 다른 표에 있던 것을 읽는다.
    let told = if from == ACCEPTED { rows.iter().find(|(table, _)| *table != ACCEPTED).copied() } else { Some((from, at)) };
    let mut what = told.and_then(|(_, at)| row_cells(&lines[at]).get(3).cloned()).unwrap_or_default();
    let link = format!("[[{}]]", relation.id);
    let listed = from == section && from != ACCEPTED;
    let mine = section == relation.verb.readme_section();
    let mut note = None;
    if !relation.add {
        match replace_piece(&what, relation.summary, None) {
            Some(left) => what = left,
            None if !what.is_empty() && told.is_some_and(|(table, _)| table == relation.verb.readme_section()) => {
                let done = if section == ACCEPTED { "뺐다" } else { "두었다" };
                note = Some(format!("색인의 {target_id} 행에 손으로 적은 글을 {done}: {what}"));
            }
            None => {}
        }
    } else if mine && !(listed && cells[2].contains(&link)) {
        what = if what.is_empty() { relation.summary.to_string() } else { format!("{what}{PIECE_JOINER}{}", relation.summary) };
    }
    let row = match verb {
        None => vec![cells[0].clone(), cells[1].clone(), front_text(changed, "created"), front_list(changed, "tags").join(", ")],
        Some(verb) => {
            let links = match (listed, mine, relation.add) {
                (true, true, true) if !cells[2].contains(&link) => format!("{}·{link}", cells[2]),
                (true, true, false) => without_link(&cells[2], &link),
                (true, _, _) => cells[2].clone(),
                _ => front_list(changed, verb.back_field()).iter().map(|id| format!("[[{id}]]")).collect::<Vec<_>>().join("·"),
            };
            vec![cells[0].clone(), cells[1].clone(), links, what]
        }
    };
    let row = row_line(&row);
    let stays = from == section;
    if stays && row_cells(&lines[at]) != row_cells(&row) {
        lines[at] = row.clone();
    }
    for (_, other) in rows.iter().rev().filter(|(_, other)| !stays || *other != at) {
        lines.remove(*other);
    }
    if !stays {
        // Accepted 표로 돌아가는 행은 번호 차례의 자리에 넣는다.
        let later = section_bounds(&lines, section).filter(|_| verb.is_none()).and_then(|(start, end)| (start..end).find(|&at| row_number(&lines[at]).is_some_and(|number| number > target)));
        match later {
            Some(later) => lines.insert(later, row),
            None => place_row(&mut lines, section, row)?,
        }
    }
    Ok((lines.join("\n"), note))
}

/// `·` 로 이은 링크에서 하나를 뺀다.
fn without_link(cell: &str, link: &str) -> String {
    [format!("·{link}"), format!("{link}·"), link.to_string()].iter().find(|found| cell.contains(found.as_str())).map_or(cell.to_string(), |found| cell.replacen(found.as_str(), "", 1))
}

fn front_text(text: &str, key: &str) -> String {
    front_field(text, key).as_ref().map(py_str).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_adr.py` 의 규칙 시험(40~372행)과 다른 동작 1·2 의 단위 시험.
    use super::*;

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
            Err(ReadmeRuleError("README 에 Accepted 섹션을 못 찾음 — 바뀐 것 없음".into()))
        );
        assert_eq!(
            insert_accepted_row("## Accepted\n\n표 없음\n", 1, "s", "t", "d", &[]),
            Err(ReadmeRuleError("README Accepted 표를 못 찾음 — 바뀐 것 없음".into()))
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

    const TARGET: &str = "---\ntitle: A\ncreated: 2026-01-01\nstatus: accepted\ntags: [x]\n---\n\n# ADR-0001 — A\nstatus: 본문 줄\n";

    fn relation<'a>(verb: LifecycleVerb, add: bool, id: &'a str, summary: &'a str) -> Relation<'a> {
        Relation { verb, add, id, summary }
    }

    /// 더하면 status 줄 바로 뒤에 칸이 들고 행이 그 표로 옮겨 가며, 빼면 글과 색인이 처음과 같다. 본문은 그대로다.
    #[test]
    fn a_relation_added_and_removed_leaves_both_files_as_they_were() {
        use LifecycleVerb::{Amends, Supersedes};
        for (verb, head, row) in [
            (Amends, "status: amended\namended_by: [ADR-0009]\ntags", "| [0003](0003-c.md) | C | [[ADR-0004]] | 요약 |\n| [0001](0001-a.md) | A | [[ADR-0009]] | 바꿈 |\n\n## Superseded"),
            (Supersedes, "status: superseded\nsuperseded_by: [ADR-0009]\ntags", "|---|---|---|---|\n| [0001](0001-a.md) | A | [[ADR-0009]] | 바꿈 |\n\n## 절차"),
        ] {
            let (target, index, note) = change_relation(TARGET, README, 1, &relation(verb, true, "ADR-0009", "바꿈")).unwrap();
            assert!(target.contains(head) && target.ends_with("# ADR-0001 — A\nstatus: 본문 줄\n"), "{target}");
            assert!(index.contains(row) && index.matches("[0001]").count() == 1 && note.is_none(), "{index}");
            assert_eq!(change_relation(&target, &index, 1, &relation(verb, true, "ADR-0009", "바꿈")).unwrap(), (target.clone(), index.clone(), None), "두 번 더한다");
            assert_eq!(change_relation(&target, &index, 1, &relation(verb, false, "ADR-0009", "바꿈")).unwrap(), (TARGET.to_string(), README.to_string(), None));
        }
    }

    /// 이미 한 번 바뀐 기록도 통째로 대신할 수 있고, 남은 관계가 상태와 표를 정한다. 여러 줄 목록도 읽는다.
    #[test]
    fn the_remaining_relations_decide_status_and_table() {
        use LifecycleVerb::{Amends, Supersedes};
        let amended = "---\nstatus: amended\namended_by:\n  - ADR-0004\nscope: x\n---\n본문\n";
        let (target, index, _) = change_relation(amended, README, 3, &relation(Amends, true, "ADR-0009", "또 바꿈")).unwrap();
        assert_eq!(target, "---\nstatus: amended\namended_by: [ADR-0004, ADR-0009]\nscope: x\n---\n본문\n");
        assert!(index.contains("| [0003](0003-c.md) | C | [[ADR-0004]]·[[ADR-0009]] | 요약; 또 바꿈 |"), "{index}");

        let (target, index, _) = change_relation(&target, &index, 3, &relation(Supersedes, true, "ADR-0010", "대체")).unwrap();
        assert!(target.contains("status: superseded\nsuperseded_by: [ADR-0010]\namended_by: [ADR-0004, ADR-0009]\n"), "{target}");
        assert!(index.contains("| [0003](0003-c.md) | C | [[ADR-0010]] | 요약; 또 바꿈; 대체 |\n\n## 절차") && index.matches("[0003]").count() == 1, "{index}");
        // 대신한 것이 남아 있으면 다른 관계를 더하고 빼도 그 표에 있다.
        let (same, kept, note) = change_relation(&target, &index, 3, &relation(Amends, false, "ADR-0009", "또 바꿈")).unwrap();
        assert!(same.contains("status: superseded\n") && kept.contains("| [[ADR-0010]] | 요약; 대체 |") && note.is_none(), "{same}{kept}");

        let (target, index, _) = change_relation(&target, &index, 3, &relation(Supersedes, false, "ADR-0010", "대체")).unwrap();
        assert!(target.contains("status: amended\namended_by: [ADR-0004, ADR-0009]\n"), "{target}");
        assert!(index.contains("| [0003](0003-c.md) | C | [[ADR-0004]]·[[ADR-0009]] | 요약; 또 바꿈 |\n\n## Superseded"), "{index}");
        let (_, index, _) = change_relation(&target, &index, 3, &relation(Amends, false, "ADR-0004", "요약")).unwrap();
        assert!(index.contains("| [0003](0003-c.md) | C | [[ADR-0009]] | 또 바꿈 |"), "{index}");
    }

    /// 두 표에 있던 행은 하나로 합친다. 사람이 고쳐 쓴 글은 빼지 않고 알린다.
    #[test]
    fn doubled_rows_merge_and_hand_written_notes_stay() {
        let doubled = README.replace("## Amended (유효)", "| [0003](0003-c.md) | 옛 C | 2026-01-03 |  |\n\n## Amended (유효)").replace("| y |\n\n|", "| y |\n|");
        let amended = "---\ncreated: 2026-01-03\nstatus: amended\namended_by: [ADR-0004]\n---\n";
        let (_, index, _) = change_relation(amended, &doubled, 3, &relation(LifecycleVerb::Amends, true, "ADR-0009", "또")).unwrap();
        assert_eq!(index.matches("[0003]").count(), 1, "{index}");
        assert!(index.contains("| C | [[ADR-0004]]·[[ADR-0009]] | 요약; 또 |"), "옮길 표에 있던 행이 남는다: {index}");
        let (_, index, note) = change_relation(amended, &doubled, 3, &relation(LifecycleVerb::Amends, false, "ADR-0004", "다른 요약")).unwrap();
        assert_eq!(index.matches("[0003]").count(), 1, "{index}");
        assert!(index.contains("| y |\n| [0003](0003-c.md) | 옛 C | 2026-01-03 |  |"), "{index}");
        assert_eq!(note.unwrap(), "색인의 ADR-0003 행에 손으로 적은 글을 뺐다: 요약");
    }

    /// 출하 색인에는 Superseded 절이 없다. 마지막 표 뒤에 만들어 넣는다. 파일의 끝이어도 된다.
    #[test]
    fn a_missing_table_is_made_after_the_last_one() {
        let made = "## Superseded (비권위 · 후속이 완전 대체)\n\n| # | Title | superseded_by | 무엇이 대체됐나 |\n|---|---|---|---|\n| [0001](0001-a.md) | A | [[ADR-0009]] | 대체 |\n";
        let (head, tail) = (README.split("## Superseded").next().unwrap(), "## 절차\n\n본문\n");
        for (index, want) in [(format!("{head}{tail}"), format!("| 요약 |\n\n{made}\n{tail}")), (head.trim_end().to_string() + "\n", format!("| 요약 |\n\n{made}"))] {
            let (_, out, _) = change_relation(TARGET, &index, 1, &relation(LifecycleVerb::Supersedes, true, "ADR-0009", "대체")).unwrap();
            assert!(out.ends_with(&want), "{out}");
        }
    }

    /// 머리말이나 행이 없으면 쓰기 전 오류다.
    #[test]
    fn a_broken_target_or_a_missing_row_is_an_error() {
        let add = relation(LifecycleVerb::Amends, true, "ADR-0100", "x");
        for text in ["# 머리말 없음\n", "---\nstatus: accepted\n", "---status: x\n---\n", ""] {
            assert_eq!(change_relation(text, README, 1, &add), Err(ReadmeRuleError("ADR-0001 frontmatter 파싱 실패 — 바뀐 것 없음".into())), "{text:?}");
        }
        let dropped = TARGET.replace("status: accepted", "status: deprecated");
        assert_eq!(change_relation(&dropped, README, 1, &add), Err(ReadmeRuleError("ADR-0001 는 물린 기록이라 바꿀 수 없다 — 바뀐 것 없음".into())));
        assert_eq!(change_relation(TARGET, README, 99, &add), Err(ReadmeRuleError("README 의 표에서 ADR-0099 행을 못 찾음 — 바뀐 것 없음".into())));
    }

    /// 제목은 표마다, 태그는 Accepted 표만, 요약은 같은 조각만 바뀐다. 다른 행은 그대로다.
    #[test]
    fn a_row_is_updated_and_dropped_alone() {
        let out = update_row(&update_row(README, 1, Some("새 제목"), Some(&strings(&["v2", "x"]))), 3, Some("다"), Some(&[]));
        assert_eq!(out, README.replace("| A | 2026-01-01 | x |", "| 새 제목 | 2026-01-01 | v2, x |").replace("| C |", "| 다 |"));
        assert_eq!(update_summary(README, 3, "요약", "새 요약"), README.replace("| 요약 |", "| 새 요약 |"));
        assert_eq!(update_summary(README, 3, "요", "새 요약"), README, "조각이 통째로 같을 때만이다");
        assert_eq!(drop_row(README, 2), README.replace("| [0002](0002-b.md) | B | 2026-01-02 | y |\n", ""));
        assert_eq!(drop_row(README, 9), README);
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
