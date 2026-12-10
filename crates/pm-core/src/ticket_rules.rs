//! 티켓 상태 디렉터리·ID 문법·머리말 문법·귀속 토큰·touches·prefix·tier 신호 (Python `domain/ticket_rules.py`).
//!
//! Python `re` 의 `$` 는 문자열 끝과 끝의 개행 하나 앞에서 맞는다. `$` 로 끝나는 정규식은 그 규칙을 따로 옮겼다.

use crate::exit::EngineError;
use crate::markdown_text::{normalized_newlines, without_bom};
use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::{safe_load, LoadError, Value};
use regex::Regex;
use std::sync::OnceLock;

pub const STATUS_DIRS: [&str; 5] = ["open", "claimed", "blocked", "done", "discarded"];
pub const TERMINAL_STATUS_DIRS: [&str; 2] = ["done", "discarded"];
/// 기본 `list` 뷰가 보는 상태 (Python `cluster_binding._LIST_ACTIVE_STATUSES` = ACTIVE_STATUS_DIRS).
pub const ACTIVE_STATUS_DIRS: [&str; 3] = ["open", "claimed", "blocked"];

/// 처분 종류(frontmatter `disposition`).
pub const DISPOSITION_MERGED: &str = "merged";
pub const DISPOSITION_DROPPED: &str = "dropped";
pub const DISPOSITION_KINDS: [&str; 2] = [DISPOSITION_MERGED, DISPOSITION_DROPPED];

/// 아이디어 상태 폴더.
pub const IDEA_STATUS_DIRS: [&str; 3] = ["open", "promoted", "killed"];

/// ID 스캔이 도는 폴더 — 상태 폴더와 draft 격리 폴더(`_ID_SCAN_STATUSES`).
pub const ID_SCAN_STATUSES: [&str; 6] = ["open", "claimed", "blocked", "done", "discarded", ".drafts"];

/// 티켓 등급(`TICKET_TIERS`). Python 은 frozenset 이라 순서가 없다.
pub const TICKET_TIERS: [&str; 3] = ["pm-direct", "normal", "hard"];

/// tier 판정에서 엔진 패키지 이름(`_ENGINE_PACKAGE`).
pub const ENGINE_PACKAGE: &str = "pm_engine";

/// 명시 `--prefix` 의 예약어(`_PREFIX_RESERVED`, 대소문자 무관).
const PREFIX_RESERVED: [&str; 1] = ["none"];

/// slug 최대 길이(글자 수).
const SLUG_MAX_CHARS: usize = 40;
const SLUG_FALLBACK: &str = "ticket";

/// tier 판정의 도구 모듈 위치.
const TIER_TOOL_PREFIX: &str = ".project_manager/tools/";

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

/// Python `pattern.match(text)` 에서 `$` 로 끝나는 정규식 — 끝의 개행 하나 앞에서도 맞는다.
fn py_dollar_match<'t>(re: &Regex, text: &'t str) -> Option<regex::Captures<'t>> {
    re.captures(text).or_else(|| text.strip_suffix('\n').and_then(|t| re.captures(t)))
}

/// 발행 규칙 티켓 ID 조각(`T-<접두>-<번호>` 또는 `T-<번호>`, Python `_TICKET_ID_BODY`). board 발행 검사·핸드오프 완료 머리 수집·
/// 부트스트랩 open 목록이 이 하나로 정규식을 짓는다.
pub const TICKET_ID_PATTERN: &str = r"T-(?:[A-Za-z0-9][A-Za-z0-9_-]*-\d+|\d+)";

fn full_ticket_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(&format!(r"\A{TICKET_ID_PATTERN}\z")).unwrap())
}

/// `_is_valid_ticket_id` — 발행 규칙 ID 문법에 완전 일치(`\A…\Z`, 끝 개행 불허).
pub fn is_valid_ticket_id(tid: &str) -> bool {
    full_ticket_id_re().is_match(tid)
}

/// `_fold_lookup` — 소문자 fold 로 같은 항목. 후보는 (소문자, 원문) 순으로 정렬해 첫 항목을 고른다.
pub fn fold_lookup<'a>(prefix: &str, pool: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let fold = prefix.to_lowercase();
    let mut candidates: Vec<(String, &'a str)> = pool.into_iter().map(|p| (p.to_lowercase(), p)).collect();
    candidates.sort();
    candidates.into_iter().find(|(lowered, _)| *lowered == fold).map(|(_, original)| original)
}

/// `_normalized_touches` — 목록이면 공백을 걷은 비지 않은 경로, 없음이면 빈 목록, 형식 불명이면 None.
pub fn normalized_touches(raw: &Value) -> Option<Vec<String>> {
    match raw {
        Value::Null => Some(Vec::new()),
        Value::Seq(items) => {
            let mut normalized = Vec::new();
            for item in items {
                let Value::Str(text) = item else { return None };
                let text = py_strip(text);
                if !text.is_empty() {
                    normalized.push(text.to_string());
                }
            }
            Some(normalized)
        }
        _ => None,
    }
}

/// `_touch_notation` — 공백과 끝 `/` 를 뗀 접두 비교 표기(빈 항목은 None).
pub fn touch_notation(item: &str) -> Option<String> {
    let value = py_strip(item).trim_end_matches('/');
    (!value.is_empty()).then(|| value.to_string())
}

/// `_touch_paths_overlap` — 폴더 접두를 양방향으로 본다.
pub fn touch_paths_overlap(left: &str, right: &str) -> bool {
    left == right || left.starts_with(&format!("{right}/")) || right.starts_with(&format!("{left}/"))
}

fn legacy_ticket_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^T-(\d+)$").unwrap())
}

/// 파이썬 `\d` 한 글자의 10진 값. 유니코드 10진 숫자는 0 부터 9 까지 이어진 열로 놓인다(Unicode 안정성 정책).
pub fn py_decimal_value(c: char) -> Option<u32> {
    if let Some(value) = c.to_digit(10) {
        return Some(value);
    }
    if !is_py_digit(c) {
        return None;
    }
    let mut run = 0u32;
    let mut code = c as u32;
    while let Some(previous) = code.checked_sub(1).and_then(char::from_u32) {
        if !is_py_digit(previous) {
            break;
        }
        run += 1;
        code -= 1;
    }
    Some(run % 10)
}

/// 파이썬 `int(digits)` — 정규식 `\d` 가 고른 숫자 열의 값. u64 를 넘으면 None(부르는 쪽이 넘침 오류나 "다름" 으로 읽는다).
/// 숫자 아닌 글자는 부르는 쪽 계약 위반이다(정규식이 고른 열만 넘긴다).
pub(crate) fn py_decimal_u64(digits: &str) -> Option<u64> {
    let mut number: u64 = 0;
    for c in digits.chars() {
        let digit = py_decimal_value(c).expect("정규식이 고른 숫자 열");
        number = number.checked_mul(10)?.checked_add(u64::from(digit))?;
    }
    Some(number)
}

/// 파이썬 `int(text)` 로 `\d` 열(앞뒤 공백 허용)을 읽는다. u64 를 넘으면 `OverflowError` 엔진 오류(Rust 판만).
fn decimal_number(tid: &str, text: &str) -> Result<u64, EngineError> {
    py_decimal_u64(py_strip(text))
        .ok_or_else(|| EngineError::new("OverflowError", format!("티켓 순번이 u64 범위를 넘는다: {}", py_repr_str(tid))))
}

/// `_ticket_id_number` — `T-NNNN` → NNNN, `T-<p>-NNN` → NNN, 그 밖은 None.
pub fn ticket_id_number(tid: &str) -> Result<Option<u64>, EngineError> {
    if py_dollar_match(prefix_re(), tid).is_some() {
        let last = tid.rsplit_once('-').expect("prefixed ID 는 `-` 를 품는다").1;
        return decimal_number(tid, last).map(Some);
    }
    match py_dollar_match(legacy_ticket_id_re(), tid) {
        Some(caps) => decimal_number(tid, &caps[1]).map(Some),
        None => Ok(None),
    }
}

fn prefix_format_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_]*$").unwrap())
}

/// `_validate_prefix` — 위반 사유, 정상이면 None.
pub fn validate_prefix(prefix: &str) -> Option<String> {
    if PREFIX_RESERVED.contains(&prefix.to_lowercase().as_str()) {
        return Some(format!(
            "prefix {} 은 예약어 — 무prefix(T-NNNN) 네임스페이스의 1급 인자다(rename/merge·`none` 은 case-insensitive). 실 prefix 로 쓸 수 없다.",
            py_repr_str(prefix)
        ));
    }
    if py_dollar_match(prefix_format_re(), prefix).is_none() {
        return Some(format!(
            "prefix {} 형식 위반 — 작업 카테고리는 `[A-Za-z0-9][A-Za-z0-9_]*`(첫 글자 영숫자·이후 영숫자/`_`·대소문자 허용·). 하이픈·특수문자·공백·빈 문자열은 금지(하이픈은 `T-{{prefix}}-NNN` ID 구분자와 충돌).",
            py_repr_str(prefix)
        ));
    }
    None
}

/// `_fold_key` — 문자열은 소문자, None 은 None.
pub fn fold_key(prefix: Option<&str>) -> Option<String> {
    prefix.map(str::to_lowercase)
}

/// `_OwnershipVerdict` — 소유 대조 판정과 그 이유.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnershipVerdict {
    pub ok: bool,
    pub owner: Option<String>,
    pub session: Option<String>,
    pub unresolved: bool,
}

/// `_owner_session_fix` — 소유 토큰을 `--task` 로 싣는 해결 문장.
pub fn owner_session_fix(claimed_by: &str) -> String {
    let owner_token = claimed_by.rsplit('/').next().unwrap_or("");
    format!(
        "소유 task 에서 `--task {owner_token}` 로 재실행하라(소유 표기가 옛 슬롯 이름이면 소유자가 먼저 `board.py migrate-identity --task <task>` 로 옮긴다)"
    )
}

/// `_ownership_rejection` — 소유 불일치 거부 문구(세 줄).
pub fn ownership_rejection(action: &str, tid: &str, verdict: &OwnershipVerdict) -> String {
    let owner = verdict.owner.as_deref().unwrap_or("");
    let fix = owner_session_fix(owner);
    let head = if verdict.unresolved {
        format!("[중단] {action} {tid}: 세션 미해소 — 이 티켓은 `{owner}` 소유다")
    } else {
        // f-string 의 None 은 `None` 으로 찍힌다.
        let session = verdict.session.as_deref().unwrap_or("None");
        format!("[중단] {action} {tid}: 이 티켓은 `{owner}` 소유다(현재 세션 `{session}`)")
    };
    let mut lines = vec![format!("{head}.")];
    if verdict.unresolved {
        lines.push(format!("  → {fix}."));
    } else {
        lines.push(format!("  → 이동: {fix} — `board.py unclaim {tid}` 후 이 세션에서 `board.py claim {tid} --task <task>`."));
    }
    lines.push(format!(
        "  → 소유 세션이 없으면: `board.py unclaim {tid} --takeover --reason <사유> --task <task>` (소유만 해제·사유는 티켓 본문과 board-git 에 남는다)."
    ));
    lines.join("\n")
}

fn slug_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^a-z0-9가-힣-]+").unwrap())
}

/// `_slugify` — 소문자로 바꾸고 허용 밖 글자 묶음을 `-` 로, 40 글자에서 자른다.
pub fn slugify(text: &str) -> String {
    let replaced = slug_re().replace_all(&text.to_lowercase(), "-").into_owned();
    let trimmed = replaced.trim_matches('-');
    let cut: String = trimmed.chars().take(SLUG_MAX_CHARS).collect();
    let cut = cut.trim_end_matches('-');
    if cut.is_empty() { SLUG_FALLBACK.to_string() } else { cut.to_string() }
}

/// `_table_cell` — 공백 묶음을 공백 하나로, `|` 를 `\|` 로, 빈 값은 `—`.
pub fn table_cell(value: &Value) -> String {
    let text = if value.truthy() { py_str(value) } else { String::new() };
    let joined = text.split(py_isspace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    if joined.is_empty() { "—".to_string() } else { joined.replace('|', "\\|") }
}

/// `TierSignals` — touches 에서 기계로 정해지는 tier 보조 신호.
#[derive(Debug, Clone, PartialEq)]
pub struct TierSignals {
    pub tool_modules: Vec<String>,
    pub shared_code: Vec<String>,
    pub docs_only: bool,
    pub unresolved_directories: Vec<String>,
}

impl TierSignals {
    /// 두 모듈 이상이거나 파일 수를 정하지 못한 선언이 있다(상향 기본값).
    pub fn h1(&self) -> bool {
        self.tool_modules.len() >= 2 || !self.unresolved_directories.is_empty()
    }
}

/// `TouchFileExpansion` — 폴더 touches 를 파일로 편 결과와 정하지 못한 선언.
#[derive(Debug, Clone, PartialEq)]
pub struct TouchFileExpansion {
    pub paths: Vec<String>,
    pub unresolved_directories: Vec<String>,
}

/// `_canonical_tier_touch` — 저장소 기준 POSIX 표기.
pub fn canonical_tier_touch(value: &str) -> String {
    let mut value = py_strip(value).replace('\\', "/");
    while let Some(rest) = value.strip_prefix("./") {
        value = rest.to_string();
    }
    value.trim_end_matches('/').to_string()
}

/// `PurePosixPath(path).parts` — 빈 마디와 `.` 마디를 버리고, 맨 앞 `/` 는 `/`(정확히 둘이면 `//`) 마디다.
fn posix_parts(path: &str) -> Vec<&str> {
    let leading = path.len() - path.trim_start_matches('/').len();
    let mut parts = Vec::new();
    match leading {
        0 => {}
        2 => parts.push("//"),
        _ => parts.push("/"),
    }
    parts.extend(path.split('/').filter(|part| !part.is_empty() && *part != "."));
    parts
}

/// `PurePath.suffix` (Python 3.12) — 마지막 마디의 마지막 `.` 부터. 맨 앞 점과 끝 점은 확장자가 아니다.
fn posix_suffix(name: &str) -> &str {
    match name.rfind('.') {
        Some(index) if index > 0 && index < name.len() - 1 => &name[index..],
        _ => "",
    }
}

/// `_is_tool_test_file` — tools 안의 시험 파일.
pub fn is_tool_test_file(path: &str) -> bool {
    let parts = posix_parts(path);
    let name = parts.last().copied().unwrap_or("");
    parts.contains(&"tests") || name.starts_with("test_") || name.ends_with("_test.py")
}

/// `_tier_tool_module_touches` — 도구 모듈 touches(시험 파일 제외), 정렬.
pub fn tier_tool_module_touches(touches: &[String]) -> Vec<String> {
    let mut modules: Vec<String> = touches
        .iter()
        .map(|raw| canonical_tier_touch(raw))
        .filter(|path| {
            path.starts_with(TIER_TOOL_PREFIX)
                && path.ends_with(".py")
                && !is_tool_test_file(&path[TIER_TOOL_PREFIX.len()..])
        })
        .collect();
    modules.sort();
    modules.dedup();
    modules
}

/// `_is_tier_document` — tier 판정에서 문서로 보는 경로.
///
/// 정리한 경로가 `.` 처럼 마디가 없으면 Python 은 `IndexError` 로 끝난다. 이 함수도 같은 자리에서 패닉한다.
pub fn is_tier_document(path: &str) -> bool {
    let path = canonical_tier_touch(path);
    if path.is_empty() {
        return false;
    }
    let parts = posix_parts(&path);
    let last = *parts.last().expect("IndexError: tuple index out of range");
    let name = last.to_uppercase();
    if ["README", "README.MD", "CHANGELOG", "CHANGELOG.MD"].contains(&name.as_str()) {
        return true;
    }
    if path == ".project_manager/wiki" || path.starts_with(".project_manager/wiki/") {
        return true;
    }
    if parts.contains(&"skills") && last == "SKILL.md" {
        return true;
    }
    if name == "AGENTS.MD" {
        return true;
    }
    parts.contains(&"agents") && [".md", ".toml"].contains(&posix_suffix(last).to_lowercase().as_str())
}

/// Python `dict.get(key)` — 매핑이 아닌 값은 Python 이 `AttributeError` 로 끝나는 자리라 패닉한다.
pub(crate) fn py_dict_get<'v>(mapping: &'v Value, key: &str) -> Option<&'v Value> {
    match mapping {
        Value::Map(_) => mapping.get(key),
        other => panic!("AttributeError: '{}' object has no attribute 'get'", other.type_name()),
    }
}

#[cfg(test)]
mod tests {

    /// Python `test_board_reid.py` 의 문법 시험 둘(매개변수 8·14 개 그대로).
    #[test]
    fn is_valid_ticket_id_accepts_issue_grammar() {
        for tid in ["T-0036", "T-0250", "T-1", "T-PAY-001", "T-finance-036", "T-service-a-001", "T-123-001", "T-x_y-009"] {
            assert!(is_valid_ticket_id(tid), "{tid}");
        }
    }

    #[test]
    fn is_valid_ticket_id_rejects_non_ids() {
        for tid in [
            "", "foo", "T-", "T-PAY", "PAY-1", "T-0036-slug", "0036", "T-PAY-", "tT-0001", "T-0250\n", "T-0250\r\n", "T-finance-036\n",
            "\nT-0250", "T-025\n0",
        ] {
            assert!(!is_valid_ticket_id(tid), "{tid:?}");
        }
    }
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
