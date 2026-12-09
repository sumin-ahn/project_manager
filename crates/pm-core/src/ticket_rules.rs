//! 티켓 상태 디렉터리·ID 문법·머리말 문법·귀속 토큰 (Python `domain/ticket_rules.py`·`markdown_text.py` 일부).

use pm_pycompat::pyfmt::py_str;
use pm_pycompat::pyyaml::{safe_load, LoadError, Value};
use regex::Regex;
use std::sync::OnceLock;

pub const STATUS_DIRS: [&str; 5] = ["open", "claimed", "blocked", "done", "discarded"];
pub const TERMINAL_STATUS_DIRS: [&str; 2] = ["done", "discarded"];
/// 기본 `list` 뷰가 보는 상태 (Python `cluster_binding._LIST_ACTIVE_STATUSES` = ACTIVE_STATUS_DIRS).
pub const ACTIVE_STATUS_DIRS: [&str; 3] = ["open", "claimed", "blocked"];

/// 맨 앞 BOM 하나를 뗀다 (`markdown_text._without_bom`).
pub fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// 개행 표기를 LF 로 (`markdown_text._normalized_newlines`).
pub fn normalized_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// 머리말 문법 실패 — 파이썬 예외 이름과 문구.
#[derive(Debug, Clone, PartialEq)]
pub enum TicketParseError {
    /// `ValueError` (missing/unterminated frontmatter)
    Value(String),
    /// PyYAML 계열 오류
    Yaml(LoadError),
}

impl TicketParseError {
    pub fn type_name(&self) -> &'static str {
        match self {
            TicketParseError::Value(_) => "ValueError",
            TicketParseError::Yaml(e) => e.kind,
        }
    }
}

impl std::fmt::Display for TicketParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TicketParseError::Value(m) => f.write_str(m),
            TicketParseError::Yaml(e) => write!(f, "{e}"),
        }
    }
}

/// `_parse_ticket_text(text, source)` — (머리말 값, 본문). 머리말이 비면 `{}`.
pub fn parse_ticket_text(text: &str, source: &str) -> Result<(Value, String), TicketParseError> {
    let text = normalized_newlines(without_bom(text));
    let Some(after_open) = text.strip_prefix("---\n") else {
        return Err(TicketParseError::Value(format!("missing frontmatter: {source}")));
    };
    let Some(end) = after_open.find("\n---\n") else {
        return Err(TicketParseError::Value(format!("unterminated frontmatter: {source}")));
    };
    let fm_text = &after_open[..end];
    let body = after_open[end + 5..].to_string();
    let fm = safe_load(fm_text).map_err(TicketParseError::Yaml)?;
    let fm = if fm.truthy() { fm } else { Value::Map(Vec::new()) };
    Ok((fm, body))
}

fn py_digit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A\d\z").unwrap())
}

/// 파이썬 정규식 `\d` (유니코드 Nd) 한 글자.
pub fn is_py_digit(c: char) -> bool {
    c.is_ascii_digit() || (!c.is_ascii() && py_digit_re().is_match(c.encode_utf8(&mut [0; 4])))
}

/// `_ticket_id_from_filename` — `({ID})(?=-|\.md\Z)` 의 역추적 순서를 그대로 따른다
/// (Rust `regex` 는 전방 탐색을 받지 않아 후보를 직접 늘어놓는다).
pub fn ticket_id_from_filename(filename: &str) -> Option<String> {
    let c: Vec<char> = filename.chars().collect();
    if c.len() < 3 || c[0] != 'T' || c[1] != '-' {
        return None;
    }
    let lookahead_ok = |end: usize| {
        c.get(end) == Some(&'-') || (end + 3 == c.len() && c[end..] == ['.', 'm', 'd'])
    };
    let take = |end: usize| Some(c[..end].iter().collect::<String>());
    let alnum = |ch: char| ch.is_ascii_alphanumeric();
    // 대안 1: T-<prefix>-<digits>
    if alnum(c[2]) {
        let mut star_max = 3;
        while star_max < c.len() && (alnum(c[star_max]) || c[star_max] == '_' || c[star_max] == '-') {
            star_max += 1;
        }
        for star_end in (3..=star_max).rev() {
            if c.get(star_end) != Some(&'-') {
                continue;
            }
            let mut d = star_end + 1;
            while d < c.len() && is_py_digit(c[d]) {
                d += 1;
            }
            for dend in (star_end + 2..=d).rev() {
                if lookahead_ok(dend) {
                    return take(dend);
                }
            }
        }
    }
    // 대안 2: T-<digits>
    let mut d = 2;
    while d < c.len() && is_py_digit(c[d]) {
        d += 1;
    }
    (3..=d).rev().find(|&dend| lookahead_ok(dend)).and_then(take)
}

fn prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^T-(?P<prefix>[A-Za-z0-9][A-Za-z0-9_-]*)-\d+$").unwrap())
}

/// `_ticket_prefix` — legacy `T-NNNN` 은 None.
pub fn ticket_prefix(tid: &str) -> Option<String> {
    if tid.is_empty() {
        return None;
    }
    let re = prefix_re();
    let caps = re.captures(tid).or_else(|| tid.strip_suffix('\n').and_then(|t| re.captures(t)))?;
    Some(caps["prefix"].to_string())
}

/// `_claimed_by_user` — `<user>/<slot>` 의 user (슬롯만·빈 값은 None).
pub fn claimed_by_user(claimed_by: &str) -> Option<String> {
    if claimed_by.is_empty() || !claimed_by.contains('/') {
        return None;
    }
    let user = claimed_by.rsplit_once('/').unwrap().0;
    (!user.is_empty()).then(|| user.to_string())
}

/// `_created_by_user` — `/` 없는 값은 user 로 본다.
pub fn created_by_user(created_by: Option<&Value>) -> Option<String> {
    let cb = created_by?;
    if *cb == Value::Null {
        return None;
    }
    let cb = py_str(cb);
    let cb = pm_pycompat::pyfmt::py_strip(&cb);
    if cb.is_empty() {
        return None;
    }
    match cb.rsplit_once('/') {
        Some((user, _)) => (!user.is_empty()).then(|| user.to_string()),
        None => Some(cb.to_string()),
    }
}

/// `_created_by_session` — `/` 뒤 마지막 토큰.
pub fn created_by_session(created_by: &str) -> Option<String> {
    let cb = pm_pycompat::pyfmt::py_strip(created_by);
    if cb.is_empty() {
        return None;
    }
    let (_, session) = cb.rsplit_once('/')?;
    (!session.is_empty()).then(|| session.to_string())
}

/// `_slot_matches`.
pub fn slot_matches(claimed_by: &str, my_slot: &str) -> bool {
    if claimed_by.is_empty() {
        return false;
    }
    claimed_by.rsplit('/').next().unwrap_or("") == my_slot
}

/// 파이썬 표현식 평가 실패 — 원본은 TypeError 등으로 traceback 을 낸다.
#[derive(Debug, Clone, PartialEq)]
pub struct PyTypeError(pub String);

/// `_tag_values(fm)` — `[str(t) for t in (fm.get("tags") or [])]`.
pub fn tag_values(fm: &Value) -> Result<Vec<String>, PyTypeError> {
    let Some(tags) = fm.get("tags").filter(|v| v.truthy()) else {
        return Ok(Vec::new());
    };
    match tags {
        Value::Seq(items) => Ok(items.iter().map(py_str).collect()),
        Value::Str(s) => Ok(s.chars().map(|c| c.to_string()).collect()),
        Value::Map(entries) => Ok(entries.iter().map(|(k, _)| py_str(k)).collect()),
        other => Err(PyTypeError(format!("'{}' object is not iterable", other.type_name()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_from_filename_follows_backtracking() {
        assert_eq!(ticket_id_from_filename("T-0001-opencode.md").as_deref(), Some("T-0001"));
        assert_eq!(ticket_id_from_filename("T-PAY-001-foo.md").as_deref(), Some("T-PAY-001"));
        assert_eq!(ticket_id_from_filename("T-service-a-001-x.md").as_deref(), Some("T-service-a-001"));
        assert_eq!(ticket_id_from_filename("T-0683-3하네스.md").as_deref(), Some("T-0683"));
        // 숫자로 끝나는 slug 는 prefixed 로 읽힌다(파이썬과 같은 모호성).
        assert_eq!(ticket_id_from_filename("T-0036-fix-123.md").as_deref(), Some("T-0036-fix-123"));
        assert_eq!(ticket_id_from_filename("T-0001.md").as_deref(), Some("T-0001"));
        assert_eq!(ticket_id_from_filename("X-1.md"), None);
        assert_eq!(ticket_id_from_filename("T-abc.md"), None);
    }

    #[test]
    fn prefix_and_tokens() {
        assert_eq!(ticket_prefix("T-PAY-001").as_deref(), Some("PAY"));
        assert_eq!(ticket_prefix("T-0164"), None);
        assert_eq!(ticket_prefix("T-123-001").as_deref(), Some("123"));
        assert_eq!(claimed_by_user("a@b/main").as_deref(), Some("a@b"));
        assert_eq!(claimed_by_user("main"), None);
        assert_eq!(created_by_user(Some(&Value::Str("bob".into()))).as_deref(), Some("bob"));
        assert_eq!(created_by_session("a/b").as_deref(), Some("b"));
        assert_eq!(created_by_session("ab"), None);
        assert!(slot_matches("u/main", "main"));
        assert!(!slot_matches("", ""));
    }

    #[test]
    fn parse_ticket_text_rules() {
        let (fm, body) = parse_ticket_text("\u{feff}---\r\nid: T-1\r\n---\r\nbody\r\n", "p").unwrap();
        assert_eq!(fm.get("id"), Some(&Value::Str("T-1".into())));
        assert_eq!(body, "body\n");
        assert_eq!(
            parse_ticket_text("no fm", "p").unwrap_err(),
            TicketParseError::Value("missing frontmatter: p".into())
        );
        assert_eq!(
            parse_ticket_text("---\nid: x\n", "p").unwrap_err(),
            TicketParseError::Value("unterminated frontmatter: p".into())
        );
        let (fm, _) = parse_ticket_text("---\n\n---\n", "p").unwrap();
        assert_eq!(fm, Value::Map(vec![]));
    }

    #[test]
    fn tag_values_casts_like_python() {
        let (fm, _) = parse_ticket_text("---\ntags: [2026, cleanup]\n---\n", "p").unwrap();
        assert_eq!(tag_values(&fm).unwrap(), vec!["2026", "cleanup"]);
        let (fm, _) = parse_ticket_text("---\ntags: ab\n---\n", "p").unwrap();
        assert_eq!(tag_values(&fm).unwrap(), vec!["a", "b"]);
    }
}
