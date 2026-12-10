//! domain 페이지 문서 규칙 (Python `domain/doc_pages.py`): covers 글롭 표기와 맞추기, `updated`·커밋 날짜 읽기, 본문
//! 위키 링크·slug, 현재-진실 페이지에 쌓인 변경 이력 lead-in 판정.
//!
//! 정규식의 문자 종류(`\s`, `\W`)와 대소문자 무시는 regex crate 의 뜻이다(공통 규칙, T-1111 다른 동작 20). 파이썬 `$` 는
//! `\n?\z` 로 옮긴다.

use pm_pycompat::pydate::{date_fromisoformat, PyDate};
use pm_pycompat::pyfmt::{py_isspace, py_rstrip, py_splitlines, py_strip};
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

/// `load_pages` 가 빼는 비-페이지 파일(`_NON_PAGE_FILES`).
pub const NON_PAGE_FILES: [&str; 2] = ["README.md", "_template.md"];
/// 초안 표시(`DRAFT_STATUS`).
pub const DRAFT_STATUS: &str = "draft";
/// lead-in 판정에 쓰는 앞부분 글자 수(`HISTORY_LEADIN_CHARS`).
pub const HISTORY_LEADIN_CHARS: usize = 120;
/// finding 글에 인용하는 lead-in 수와 한 인용의 최대 글자 수.
pub const HISTORY_DETAIL_LIMIT: usize = 3;
pub const HISTORY_DETAIL_WIDTH: usize = 60;
/// 날짜 글에서 읽는 앞 글자 수(`[:10]`, code point).
const ISO_DATE_CHARS: usize = 10;
/// git `:(glob)` 경로 조건 머리.
const GLOB_MAGIC: &str = ":(glob)";

/// 시점 스탬프 문법(`_TIME_STAMP_PATTERN`)과 작업 스탬프(`_WORK_STAMP_PATTERN`).
const TIME_STAMP_PATTERN: &str = r"\d{4}-\d{2}-\d{2}|PM\s*\d+\s*차|v\d+\.\d+(?:\.\d+)?";
const WORK_STAMP_PATTERN: &str = r"T-\d{3,}";

fn regex(cell: &'static OnceLock<Regex>, pattern: impl FnOnce() -> String) -> &'static Regex {
    cell.get_or_init(|| Regex::new(&pattern()).expect("고정 정규식"))
}

/// `HISTORY_STAMP_RE`.
fn history_stamp() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || format!("(?:{TIME_STAMP_PATTERN}|{WORK_STAMP_PATTERN})"))
}

/// `HISTORY_STAMP_HEAD_RE` (match).
fn history_stamp_head() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || format!(r"\A\W*(?:{TIME_STAMP_PATTERN}|{WORK_STAMP_PATTERN})"))
}

/// `HISTORY_TIME_STAMP_HEAD_RE` (match).
fn history_time_stamp_head() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || format!(r"\A\W*(?:{TIME_STAMP_PATTERN})"))
}

/// `HISTORY_LABEL_RE` (search, 대소문자 무시).
fn history_label() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || r"(?i)(?:delta|changelog|재검증|checkpoint|변경\s*이력|갱신\s*이력|히스토리|변경\s*기록)".into())
}

/// `HISTORY_SECTION_TITLE_RE` (match, 대소문자 무시).
fn history_section_title() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || {
        r"(?i)\A\W*(?:변경\s*이력|갱신\s*이력|수정\s*이력|변경\s*기록|이력|히스토리|연혁|changelog|change\s+log|revision\s+history|history)"
            .into()
    })
}

fn history_heading() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || r"\A\s{0,3}#{2,6}\s+(.*)\n?\z".into())
}

fn history_quote() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || r"\A\s{0,3}>\s*(.*)\n?\z".into())
}

fn history_bold() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || r"\A\s{0,3}(?:[-*+]\s+)?\*\*(.+?)\*\*".into())
}

fn fence_open() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || r"\A[ \t]{0,3}(`{3,}|~{3,})".into())
}

/// `_WIKILINK_RE` — `[[슬러그]]`(별칭 `[[슬러그|글]]` 의 슬러그 부분).
fn wikilink() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, || r"\[\[([^\]|]+)".into())
}

// ── covers 글롭 맞추기 ──────────────────────────────────────────────────

/// `_glob_to_regex(pattern)` 의 정규식 글 — `**/` 는 마디 0개 이상, 끝 `/**` 는 부모 포함, 그 밖의 `**` 는 아무 글자,
/// `*` 는 `/` 없는 글자, 나머지는 글자 그대로. 파이썬 `^…$` 는 `\A…\n?\z` 다.
fn glob_regex_text(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '*' if chars.get(i + 1) == Some(&'*') => {
                if chars.get(i + 2) == Some(&'/') {
                    out.push("(?:.*/)?".into());
                    i += 3;
                } else if out.last().map(String::as_str) == Some("/") {
                    *out.last_mut().expect("방금 본 마지막 조각") = "(?:/.*)?".into();
                    i += 2;
                } else {
                    out.push(".*".into());
                    i += 2;
                }
            }
            '*' => {
                out.push("[^/]*".into());
                i += 1;
            }
            '/' => {
                out.push("/".into());
                i += 1;
            }
            other => {
                out.push(regex::escape(&other.to_string()));
                i += 1;
            }
        }
    }
    format!(r"\A{}\n?\z", out.concat())
}

thread_local! {
    /// 글롭마다 만든 정규식(파이썬 `re` 의 컴파일 캐시 자리).
    static GLOB_REGEX_CACHE: RefCell<HashMap<String, Regex>> = RefCell::new(HashMap::new());
}

/// `_glob_to_regex(glob).match(path)` 의 참·거짓.
pub fn covers_glob_matches(glob: &str, path: &str) -> bool {
    GLOB_REGEX_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let compiled = cache
            .entry(glob.to_string())
            .or_insert_with(|| Regex::new(&glob_regex_text(glob)).expect("글롭에서 만든 정규식은 언제나 맞는 꼴이다"));
        compiled.is_match(path)
    })
}

/// `_path_matches_covers(path, covers)`.
pub fn path_matches_covers(path: &str, covers: &[String]) -> bool {
    covers.iter().any(|glob| covers_glob_matches(glob, path))
}

/// `_escape_glob_literals(g)` — `\` 를 먼저, 다음 `?`·`[`·`]` 앞에 `\` 를 붙인다(`*` 는 그대로).
pub fn escape_glob_literals(glob: &str) -> String {
    let mut out = glob.replace('\\', "\\\\");
    for special in ['?', '[', ']'] {
        out = out.replace(special, &format!("\\{special}"));
    }
    out
}

/// `_is_supported_covers_glob(g)` — 두 방언이 같은 뜻인 꼴인가(글자 그대로, `*`, 경계 `**`, 글자 그대로 앞부분의 끝 `/**`).
pub fn is_supported_covers_glob(glob: &str) -> bool {
    if glob.starts_with('/') {
        return false;
    }
    let mut chars = glob.chars();
    if matches!((chars.next(), chars.next()), (Some(letter), Some(':')) if letter.is_ascii_alphabetic()) {
        return false;
    }
    if glob.split(['\\', '/']).any(|part| part == "..") {
        return false;
    }
    if let Some(prefix) = glob.strip_suffix("/**") {
        if prefix.contains('*') {
            return false;
        }
    }
    let bytes = glob.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'*' {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < bytes.len() && bytes[j] == b'*' {
            j += 1;
        }
        match j - i {
            1 => {}
            2 => {
                let left = i == 0 || bytes[i - 1] == b'/';
                let right = j == bytes.len() || bytes[j] == b'/';
                if !(left && right) {
                    return false;
                }
            }
            _ => return false,
        }
        i = j;
    }
    true
}

/// `covers_glob_pathspec(glob)` — 앞뒤 공백을 뗀 지원 꼴 글롭의 `:(glob)` 경로 조건. 빈 글·지원 밖 꼴은 None.
pub fn covers_glob_pathspec(glob: &str) -> Option<String> {
    let glob = py_strip(glob);
    if glob.is_empty() || !is_supported_covers_glob(glob) {
        return None;
    }
    Some(format!("{GLOB_MAGIC}{}", escape_glob_literals(glob)))
}

// ── 날짜 ────────────────────────────────────────────────────────────────

fn first_chars(text: &str, count: usize) -> &str {
    match text.char_indices().nth(count) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// `_parse_updated_date(updated)` — date·datetime 은 날짜, 글은 앞뒤 공백을 뗀 앞 10글자의 `fromisoformat`, 그 밖은 None.
pub fn parse_updated_date(updated: &Value) -> Option<PyDate> {
    match updated {
        Value::Date { year, month, day } => Some(PyDate { year: *year, month: *month, day: *day }),
        Value::DateTime(dt) => Some(PyDate { year: dt.year, month: dt.month, day: dt.day }),
        Value::Str(text) => date_fromisoformat(first_chars(py_strip(text), ISO_DATE_CHARS)),
        _ => None,
    }
}

/// `_parse_commit_date(out)` — `%cI` 출력의 날짜 부분. 빈 출력·못 읽는 글은 None.
pub fn parse_commit_date(out: &str) -> Option<PyDate> {
    let out = py_strip(out);
    if out.is_empty() {
        return None;
    }
    date_fromisoformat(first_chars(out, ISO_DATE_CHARS))
}

// ── 본문 ────────────────────────────────────────────────────────────────

/// `page_slug(page)` — 파일 이름의 `Path.stem`(Python 3.12 규칙: 마지막 `.` 이 처음도 끝도 아닐 때만 뗀다).
pub fn page_slug(path: &Path) -> String {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    match name.rfind('.') {
        Some(index) if index > 0 && index < name.len() - 1 => name[..index].to_string(),
        _ => name,
    }
}

/// `_markdown_without_fenced_code(body)` — 울타리 코드 블록(``` 또는 ~~~ 세 개 이상)을 뺀 본문.
pub fn markdown_without_fenced_code(body: &str) -> String {
    let mut visible = String::with_capacity(body.len());
    let mut fence: Option<char> = None;
    for line in py_splitlines(body, true) {
        if let Some(found) = fence_open().captures(line) {
            let token = found.get(1).expect("묶음 1").as_str();
            let mark = token.chars().next().expect("세 글자 이상");
            match fence {
                None => fence = Some(mark),
                Some(open) if open == mark => fence = None,
                Some(_) => {}
            }
            continue;
        }
        if fence.is_none() {
            visible.push_str(line);
        }
    }
    visible
}

/// `_wikilink_targets(body)` — 위키 링크 대상(앞뒤 공백을 떼고 소문자).
pub fn wikilink_targets(body: &str) -> HashSet<String> {
    wikilink()
        .captures_iter(body)
        .map(|found| py_strip(found.get(1).expect("묶음 1").as_str()).to_lowercase())
        .collect()
}

/// `_is_history_leadin(text, stamp_head, section_title)`.
fn is_history_leadin(text: &str, stamp_head: bool, section_title: bool) -> bool {
    let head = first_chars(text, HISTORY_LEADIN_CHARS);
    if section_title && history_section_title().is_match(head) {
        return true;
    }
    if stamp_head && history_stamp_head().is_match(head) {
        return true;
    }
    history_stamp().is_match(head) && history_label().is_match(head)
}

/// `history_leadins(body)` — 헤딩·인용 항목 첫 줄·줄머리 굵은 도입부 가운데 이력 항목의 lead-in(울타리 코드 제외).
pub fn history_leadins(body: &str) -> Vec<String> {
    let mut leadins = Vec::new();
    let mut quote_entry_open = false;
    let visible = markdown_without_fenced_code(body);
    for raw in py_splitlines(&visible, false) {
        let line = py_rstrip(raw);
        if let Some(heading) = history_heading().captures(line) {
            quote_entry_open = false;
            let text = heading.get(1).expect("묶음 1").as_str();
            if is_history_leadin(text, true, true) {
                leadins.push(text.to_string());
            }
            continue;
        }
        if let Some(quote) = history_quote().captures(line) {
            let inner = py_strip(quote.get(1).expect("묶음 1").as_str());
            if inner.is_empty() {
                quote_entry_open = false;
                continue;
            }
            if !quote_entry_open {
                quote_entry_open = true;
                if is_history_leadin(inner, true, false) {
                    leadins.push(inner.to_string());
                }
            } else if history_time_stamp_head().is_match(inner) {
                leadins.push(inner.to_string());
            }
            continue;
        }
        quote_entry_open = false;
        if py_strip(line).is_empty() {
            continue;
        }
        if let Some(bold) = history_bold().captures(line) {
            let text = bold.get(1).expect("묶음 1").as_str();
            if is_history_leadin(text, false, false) {
                leadins.push(text.to_string());
            }
        }
    }
    leadins
}

/// `_history_detail(leadins)` — 개수, 규칙 한 줄, lead-in 인용(앞 3개, 60글자 넘으면 자르고 `…`).
pub fn history_detail(leadins: &[String]) -> String {
    let shown: Vec<String> = leadins
        .iter()
        .take(HISTORY_DETAIL_LIMIT)
        .map(|text| {
            let flat = text.split(py_isspace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
            if flat.chars().count() > HISTORY_DETAIL_WIDTH {
                format!("{}…", first_chars(&flat, HISTORY_DETAIL_WIDTH))
            } else {
                flat
            }
        })
        .collect();
    let hidden = leadins.len() - shown.len();
    let tail = if hidden > 0 { format!(" 외 {hidden}건") } else { String::new() };
    format!(
        "변경 이력 항목 {}개 — 현재-진실 페이지엔 *지금 유효한 것*만 두고 '언제 왜 바뀌었나'는 log/ADR 로 옮긴다(페이지는 링크만): {}{tail}",
        leadins.len(),
        shown.join(" · ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 비교 자료에 들어가지 않는 글자(regex crate 의 문자 종류·대소문자 규칙으로 파이썬과 갈리는 글자)의 Rust 답 — 공통 규칙대로
    /// crate 의 뜻이다(T-1111 다른 동작 20).
    #[test]
    fn crate_character_classes_are_used_as_is() {
        // `\s` 는 U+001C~U+001F 를 맞추지 않는다(파이썬은 맞춘다): 헤딩 뒤 공백 자리의 U+001F 는 헤딩이 아니다.
        assert!(history_leadins("##\u{1f}2026-01-01 바뀜\n").is_empty());
        // 헤딩 앞의 `\W*` 는 결합 부호(범주 M)를 낱말 글자로 본다(파이썬은 아니다): 스탬프가 앞에 오지 않는다.
        assert!(history_leadins("## \u{301}2026-01-01 바뀜\n").is_empty());
        // `(?i)` 의 `i` 는 `İ` 를 맞추지 않는다(파이썬은 맞춘다).
        assert!(history_leadins("## HİSTORY\n").is_empty());
        // `\s` 줄 머리 들여쓰기는 crate 의 공백이다.
        assert_eq!(history_leadins("  ## 2026-01-01 바뀜\n"), ["2026-01-01 바뀜"]);
        // 소문자 바꾸기는 Rust 표다.
        assert_eq!(wikilink_targets("[[ ΣA ]]"), HashSet::from(["σa".to_string()]));
    }

    #[test]
    fn stem_follows_python_pathlib() {
        for (name, stem) in [("a.md", "a"), (".md", ".md"), ("a.b.md", "a.b"), ("a.", "a."), ("noext", "noext")] {
            assert_eq!(page_slug(Path::new(name)), stem, "{name}");
        }
        assert_eq!(page_slug(Path::new("dir/x.md")), "x");
    }

    // ── test_domain_freshness.py: covers 글롭 꼴 ──

    #[test]
    fn covers_glob_pathspec_wraps_original_glob() {
        assert_eq!(covers_glob_pathspec("src/*.py").as_deref(), Some(":(glob)src/*.py"));
        assert_eq!(covers_glob_pathspec("**/x.py").as_deref(), Some(":(glob)**/x.py"));
        assert_eq!(covers_glob_pathspec(".project_manager/tools/domain.py").as_deref(), Some(":(glob).project_manager/tools/domain.py"));
    }

    #[test]
    fn covers_glob_pathspec_blank_is_none() {
        assert_eq!(covers_glob_pathspec(""), None);
        assert_eq!(covers_glob_pathspec("   "), None);
    }

    #[test]
    fn covers_glob_pathspec_escapes_glob_specials() {
        assert_eq!(covers_glob_pathspec("src/*.py").as_deref(), Some(":(glob)src/*.py"));
        assert_eq!(covers_glob_pathspec("a/**/b").as_deref(), Some(":(glob)a/**/b"));
        assert_eq!(covers_glob_pathspec("src/foo?.py").as_deref(), Some(r":(glob)src/foo\?.py"));
        assert_eq!(covers_glob_pathspec("src/[ab].py").as_deref(), Some(r":(glob)src/\[ab\].py"));
        assert_eq!(covers_glob_pathspec(r"a\b").as_deref(), Some(r":(glob)a\\b"));
    }

    #[test]
    fn is_supported_covers_glob_classification() {
        for glob in ["src/b.py", "src/a/x.py", "src", "src/**", "src/nested/**", "src/*.py", "src/*", "*.py", "**/x.py", "src/**/x.py", "**/*.py", "..foo/bar"] {
            assert!(is_supported_covers_glob(glob), "{glob}");
        }
        for glob in ["**.py", "src/**.py", "a**b", "x**", "**foo/bar", "a/***/b", "/etc/passwd", "/abs/**", "../outside/**", "a/../b/**", "C:/Users/x", r"C:\win", "*/**", "a*b/**", "src/*/**", "*/literal/**", "a*/**", "**/x/**"] {
            assert!(!is_supported_covers_glob(glob), "{glob}");
        }
    }
}
