//! v1.10.x 홈을 v2 로 올리는 다리(R9-02)의 순수 규칙 — 판 읽기, 명령 줄 바꾸기(U2 C), local.conf 옮김·지움, v1.10.0 출하본 sha256 표.
//!
//! 자료 둘은 실행 파일에 넣는다: 명령 줄 대응표 `bridge_command_map.tsv`(R9-08 의 문서 표기 고침도 읽는 단일 기준)와 v1.10.0 출하본
//! 표 `bridge_v110_sha256.tsv`. 둘 다 v2.1.0 에서 다리와 함께 지운다. 자료 해석 실패는 시험이 막는다(실행 중 해석은 빌드에 넣은 자료다).
//!
//! 줄 바꾸기는 한 줄(줄 끝 문자 뺀 글)에 차례로 적용한다: `exact` 토큰 → 경로 꼴(`[해석기 ].project_manager/tools/<도구>.py`) → 맨 이름
//! 꼴(`<도구>.py <인자>`). 없어진 도구·하위 명령·옵션이면 바꾸지 않는다. 인식 목록 밖 해석기(`python3.11`, `/usr/bin/python3`,
//! `python3 -B` 꼴)가 앞에 남게 되는 자리도 바꾸지 않는다(돌지 않는 줄을 만들지 않는다). 바꾼 뒤에도 표지가 남으면 알림이다. 두 번 적용해도
//! 같다.

use crate::conf_schema::{is_legacy_key, legacy_replacement, LEGACY_KEY_MAP, PER_HARNESS_WINDOW_DISPLAY};
use pm_pycompat::pyfmt::py_strip;
use std::sync::OnceLock;

/// v1 엔진 표지 파일(홈 상대). 판 읽기와 다리 중간 판정에 쓴다. B01 이 마지막에 지운다.
pub const V1_ENGINE_INIT_REL: &str = ".project_manager/tools/pm_engine/__init__.py";
/// v1 엔진 사본 폴더(홈 상대).
pub const V1_TOOLS_REL: &str = ".project_manager/tools";
/// v1.10.0 출하본 표의 판(기록 항목의 `version`).
pub const V110_TABLE_VERSION: &str = "v1.10.0";
const ENGINE_REV_HEAD: &str = "ENGINE_REV = \"";
const V110_PREFIX: &str = "v1.10.";

const COMMAND_MAP_TEXT: &str = include_str!("bridge_command_map.tsv");
const V110_TABLE_TEXT: &str = include_str!("bridge_v110_sha256.tsv");

/// 경로 꼴의 머리와 꼬리.
const TOOLS_PATH_HEAD: &str = ".project_manager/tools/";
const PY_SUFFIX: &str = ".py";
/// 바꾼 경로 꼴의 실행 파일 자리.
const BIN_PM: &str = ".project_manager/bin/pm";
/// 맨 이름 꼴을 바꾼 머리.
const BARE_PM: &str = "pm";
/// 경로 꼴 앞의 해석기(긴 것 먼저 본다. `py -3.<수>` 는 따로 본다).
const INTERPRETERS: [&str; 4] = ["py -3", "python3", "python", "py"];
const PY_VERSIONED_HEAD: &str = "py -3.";
/// 명령 범위를 끝내는 글자(셸 구분·주석·인용 닫기).
const COMMAND_END: [char; 7] = ['`', '|', ';', '&', '#', ')', '"'];
/// 맨 이름 꼴 앞에 올 수 있는 글자(줄 처음 포함).
const BARE_LEAD: [char; 6] = [' ', '\t', '`', '\'', '"', '('];
/// 바꿀 자리 앞 낱말을 끊는 글자.
const WORD_BREAK: [char; 6] = [' ', '\t', '`', '\'', '"', '('];
/// 해석기 꼴 낱말의 마지막 경로 성분(소문자): 이 머리로 시작하거나 이 이름과 같다.
const INTERPRETER_WORD_HEAD: &str = "python";
const INTERPRETER_WORD_LAUNCHER: &str = "py";

/// v1 엔진 표지 파일 글에서 `ENGINE_REV = "<값>"` 줄의 값.
pub fn v1_engine_rev(init_py: &str) -> Option<&str> {
    init_py.lines().find_map(|line| line.trim_end_matches('\r').strip_prefix(ENGINE_REV_HEAD)?.strip_suffix('"'))
}

/// `v1.10.<수>` 꼴인가.
pub fn is_v110(rev: &str) -> bool {
    rev.strip_prefix(V110_PREFIX).is_some_and(|patch| !patch.is_empty() && patch.bytes().all(|byte| byte.is_ascii_digit()))
}

// ── 명령 줄 대응표 ──

/// 대응표 — 종류별 행(파일 차례).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandMap {
    /// (옛 도구 이름, 새 `pm` 하위 명령 낱말)
    pub tools: Vec<(String, String)>,
    pub gone_tools: Vec<String>,
    /// (도구, 없어진 하위 명령)
    pub gone_subs: Vec<(String, String)>,
    /// (도구, 하위 명령(있으면 그 하위 명령일 때만), 없어진 옵션)
    pub gone_args: Vec<(String, Option<String>, String)>,
    /// (옛 토큰, 새 토큰) — 긴 옛 토큰 먼저.
    pub exact: Vec<(String, String)>,
    pub marks: Vec<String>,
}


/// 대응표 글을 읽는다. 꼴이 틀린 줄은 그 줄 번호와 사유.
pub fn parse_command_map(text: &str) -> Result<CommandMap, String> {
    let mut map = CommandMap::default();
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cells: Vec<&str> = line.split('\t').collect();
        let [kind, old, new] = cells[..] else { return Err(format!("{}째 줄: 탭 셋 칸이 아니다", index + 1)) };
        if old.is_empty() || new.is_empty() {
            return Err(format!("{}째 줄: 빈 칸이 있다", index + 1));
        }
        match kind {
            "tool" => map.tools.push((old.to_string(), new.to_string())),
            "gone-tool" => map.gone_tools.push(old.to_string()),
            "gone-sub" => map.gone_subs.push((old.to_string(), new.to_string())),
            "gone-arg" => {
                let (tool, sub) = match old.split_once(' ') {
                    Some((tool, sub)) => (tool.to_string(), Some(sub.to_string())),
                    None => (old.to_string(), None),
                };
                map.gone_args.push((tool, sub, new.to_string()));
            }
            "exact" => map.exact.push((old.to_string(), new.to_string())),
            "mark" => map.marks.push(old.to_string()),
            other => return Err(format!("{}째 줄: 모르는 종류 '{other}'", index + 1)),
        }
    }
    map.exact.sort_by(|left, right| right.0.len().cmp(&left.0.len()));
    Ok(map)
}

/// 실행 파일에 넣은 대응표(빌드에 넣은 자료라 해석은 시험이 본다).
pub fn command_map() -> &'static CommandMap {
    static MAP: OnceLock<CommandMap> = OnceLock::new();
    MAP.get_or_init(|| parse_command_map(COMMAND_MAP_TEXT).expect("빌드에 넣은 대응표는 시험이 해석을 본다"))
}

impl CommandMap {
    fn new_words(&self, tool: &str) -> Option<&str> {
        self.tools.iter().find(|(old, _)| old == tool).map(|(_, new)| new.as_str())
    }

    /// 도구 뒤 명령 범위의 낱말로 보아 바꾸면 안 되는가(없어진 도구·하위 명령·옵션).
    fn blocked(&self, tool: &str, words: &[&str]) -> bool {
        if self.gone_tools.iter().any(|gone| gone == tool) {
            return true;
        }
        let first = words.iter().find(|word| !word.starts_with('-')).copied();
        if self.gone_subs.iter().any(|(gone_tool, sub)| gone_tool == tool && Some(sub.as_str()) == first) {
            return true;
        }
        self.gone_args.iter().any(|(gone_tool, sub, option)| {
            gone_tool == tool
                && sub.as_deref().is_none_or(|sub| Some(sub) == first)
                && words.iter().any(|word| word.split('=').next() == Some(option.as_str()))
        })
    }

    /// 표지가 남았는가 — `mark` 행 글이 들어 있거나, 앞뒤가 이름 글자가 아닌 `<도구>.py` 가 있다.
    fn has_mark(&self, text: &str) -> bool {
        if self.marks.iter().any(|mark| text.contains(mark.as_str())) {
            return true;
        }
        self.tools.iter().map(|(old, _)| old.as_str()).chain(self.gone_tools.iter().map(String::as_str)).any(|tool| {
            let needle = format!("{tool}{PY_SUFFIX}");
            text.match_indices(&needle).any(|(at, _)| {
                let before = text[..at].chars().next_back();
                let after = text[at + needle.len()..].chars().next();
                !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-') && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
        })
    }
}

/// 이름 글자(`[A-Za-z0-9_]`).
fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// 경로 꼴 앞에 오면 안 되는 글자(`[A-Za-z0-9_./\\-]`).
fn is_path_char(c: char) -> bool {
    is_name_char(c) || matches!(c, '.' | '/' | '\\' | '-')
}

/// `text[..at]` 끝의 해석기 앞자리(해석기와 그 뒤 공백을 뺀 자리). 해석기가 없으면 None.
fn interpreter_start(text: &str, at: usize) -> Option<usize> {
    let before = &text[..at];
    let trimmed = before.trim_end_matches([' ', '\t']);
    if trimmed.len() == before.len() {
        return None;
    }
    let versioned = trimmed.trim_end_matches(|c: char| c.is_ascii_digit());
    let start = if versioned.len() < trimmed.len() && versioned.ends_with(PY_VERSIONED_HEAD) {
        Some(versioned.len() - PY_VERSIONED_HEAD.len())
    } else {
        INTERPRETERS.iter().find(|name| trimmed.ends_with(**name)).map(|name| trimmed.len() - name.len())
    }?;
    (!trimmed[..start].chars().next_back().is_some_and(is_path_char)).then_some(start)
}

/// `text[..end]` 끝에서 공백을 건넌 앞 낱말(낱말 끊는 글자로 나눔)과 그 시작 자리. 공백이 없거나 낱말이 비면 None.
fn previous_word(text: &str, end: usize) -> Option<(&str, usize)> {
    let before = &text[..end];
    let trimmed = before.trim_end_matches([' ', '\t']);
    if trimmed.len() == before.len() {
        return None;
    }
    let start = trimmed.rfind(WORD_BREAK).map_or(0, |index| index + 1);
    (start < trimmed.len()).then(|| (&trimmed[start..], start))
}

/// 해석기 꼴 낱말인가 — 마지막 경로 성분이 대소문자 무시로 `python` 으로 시작하거나 `py` 와 같다(`=` 가 든 환경 변수 대입은 아니다).
fn is_interpreter_word(word: &str) -> bool {
    if word.contains('=') {
        return false;
    }
    let last = word.rsplit(['/', '\\']).next().unwrap_or(word).to_ascii_lowercase();
    last.starts_with(INTERPRETER_WORD_HEAD) || last == INTERPRETER_WORD_LAUNCHER
}

/// 바꿀 자리 앞에 해석기가 남는가 — 앞 낱말이 해석기 꼴이거나, 대시 옵션 낱말들을 건넌 앞 낱말이 해석기 꼴이다.
fn interpreter_left(text: &str, at: usize) -> bool {
    let mut end = at;
    while let Some((word, start)) = previous_word(text, end) {
        if !word.starts_with('-') {
            return is_interpreter_word(word);
        }
        end = start;
    }
    false
}

/// 도구 뒤 명령 범위의 낱말(끝 글자 앞까지, 공백으로 나눔).
fn command_words(rest: &str) -> Vec<&str> {
    let end = rest.find(COMMAND_END).unwrap_or(rest.len());
    rest[..end].split_whitespace().collect()
}

/// `.py` 뒤가 이름 글자가 아닌 `<이름>.py` 를 `rest` 머리에서 읽는다 — (이름, 바이트 길이).
fn tool_name_at(rest: &str) -> Option<(&str, usize)> {
    let name_len = rest.find(|c: char| !is_name_char(c)).unwrap_or(rest.len());
    let name = &rest[..name_len];
    let after = rest[name_len..].strip_prefix(PY_SUFFIX)?;
    if name.is_empty() || after.chars().next().is_some_and(is_name_char) {
        return None;
    }
    Some((name, name_len + PY_SUFFIX.len()))
}

/// 경로 꼴 바꾸기 한 번(왼쪽부터).
fn rewrite_path_form(map: &CommandMap, line: &str) -> String {
    let mut out = String::new();
    let mut cursor = 0;
    let mut search = 0;
    while let Some(found) = line[search..].find(TOOLS_PATH_HEAD) {
        let at = search + found;
        search = at + TOOLS_PATH_HEAD.len();
        let Some((tool, length)) = tool_name_at(&line[search..]) else { continue };
        let end = search + length;
        let Some(new) = map.new_words(tool) else { continue };
        if map.blocked(tool, &command_words(&line[end..])) {
            continue;
        }
        let start = match interpreter_start(line, at) {
            Some(start) if start >= cursor => start,
            _ if line[..at].chars().next_back().is_some_and(is_path_char) || interpreter_left(line, at) => continue,
            _ => at,
        };
        out.push_str(&line[cursor..start]);
        out.push_str(&format!("{BIN_PM} {new}"));
        cursor = end;
        search = end;
    }
    out.push_str(&line[cursor..]);
    out
}

/// 맨 이름 꼴 바꾸기 한 번(왼쪽부터) — 뒤에 공백과 글자·`-` 로 시작하는 낱말이 올 때만.
fn rewrite_bare_form(map: &CommandMap, line: &str) -> String {
    let mut out = String::new();
    let mut cursor = 0;
    let mut search = 0;
    while let Some(found) = line[search..].find(PY_SUFFIX) {
        let suffix_at = search + found;
        search = suffix_at + PY_SUFFIX.len();
        let name_start = line[..suffix_at].char_indices().rev().find(|(_, c)| !is_name_char(*c)).map_or(0, |(index, c)| index + c.len_utf8());
        if name_start < cursor || name_start == suffix_at {
            continue;
        }
        if line[..name_start].chars().next_back().is_some_and(|c| !BARE_LEAD.contains(&c)) || interpreter_left(line, name_start) {
            continue;
        }
        let tool = &line[name_start..suffix_at];
        let rest = &line[search..];
        let gap = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        if gap == 0 || !rest[gap..].chars().next().is_some_and(|c| c.is_alphabetic() || c == '-') {
            continue;
        }
        let Some(new) = map.new_words(tool) else { continue };
        if map.blocked(tool, &command_words(rest)) {
            continue;
        }
        out.push_str(&line[cursor..name_start]);
        out.push_str(&format!("{BARE_PM} {new}"));
        cursor = search;
    }
    out.push_str(&line[cursor..]);
    out
}

/// 한 줄 바꾸기 결과 — 바꾼 글과 알림(바꾼 뒤에도 표지가 남음).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineRewrite {
    pub text: String,
    pub notice: bool,
}

/// 줄 끝 없는 한 줄을 바꾼다.
pub fn rewrite_line(line: &str) -> LineRewrite {
    let map = command_map();
    let mut text = line.to_string();
    for (old, new) in &map.exact {
        text = text.replace(old.as_str(), new);
    }
    let text = rewrite_bare_form(map, &rewrite_path_form(map, &text));
    let notice = map.has_mark(&text);
    LineRewrite { text, notice }
}

/// 글 바꾸기 결과 — 바꾼 글(줄 끝 보존), 바꾼 줄 수, 알림 줄 번호(1부터).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextRewrite {
    pub text: String,
    pub changed: usize,
    pub notices: Vec<usize>,
}

/// 글 전체를 줄마다 바꾼다(`\n`·`\r\n`·끝 줄 끝 없음을 그대로 둔다).
pub fn rewrite_text(text: &str) -> TextRewrite {
    let mut out = String::with_capacity(text.len());
    let (mut changed, mut notices) = (0, Vec::new());
    for (index, piece) in text.split_inclusive('\n').enumerate() {
        let body = piece.strip_suffix('\n').map(|body| body.strip_suffix('\r').unwrap_or(body)).unwrap_or(piece);
        let rewritten = rewrite_line(body);
        if rewritten.text != body {
            changed += 1;
        }
        if rewritten.notice {
            notices.push(index + 1);
        }
        out.push_str(&rewritten.text);
        out.push_str(&piece[body.len()..]);
    }
    TextRewrite { text: out, changed, notices }
}

// ── local.conf ──

/// v1 전용 키(다리가 지운다).
pub const V1_ONLY_KEYS: [&str; 4] = ["runtime.py", "upstream.path", "upstream.rev", "upstream.seen_rev"];
/// v1 표지 키(LEGACY_KEY_MAP 옛 이름과 `ctx_window_tokens_<하네스>` 밖의 것). `upstream.path` 는 v2 개발 checkout 값이라 표지가 아니다.
const V1_MARK_KEYS: [&str; 3] = ["runtime.py", "upstream.rev", "upstream.seen_rev"];
/// 남은 % 에서 쓴 % 로 바뀌는 새 키(v1.10.0 `_USED_PCT_FROM_REMAINING`).
const USED_PCT_FROM_REMAINING: [&str; 2] = ["ctx.checkpoint_at_pct", "ctx.precompact_at_pct"];
const PCT_MAX: i64 = 100;

/// 정수가 아닌 남은 % 옛 값.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotInteger {
    pub key: String,
    pub value: String,
}

/// 넣은 차례를 지키는 키 갱신(같은 키는 그 자리 값만 바꾼다, Python dict 대입).
fn put(updates: &mut Vec<(String, Option<String>)>, key: &str, value: Option<String>) {
    match updates.iter_mut().find(|(known, _)| known == key) {
        Some(slot) => slot.1 = value,
        None => updates.push((key.to_string(), value)),
    }
}

fn used_pct(key: &str, value: &str) -> Result<String, NotInteger> {
    let text = py_strip(value);
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(NotInteger { key: key.to_string(), value: value.to_string() });
    }
    let number: i64 = text.parse().map_err(|_| NotInteger { key: key.to_string(), value: value.to_string() })?;
    Ok((PCT_MAX - number).to_string())
}

/// 다리의 local.conf 바꿀 목록(`None` 은 그 줄을 지움). v1 표지 키가 하나도 없으면 빈 목록(읽기만 한다).
/// 옮김은 v1.10.0 `rename_updates` 와 같은 규칙이고, 그 뒤 대체 없는 옛 키와 v1 전용 키(옮김이 만든 같은 이름 포함)를 지운다.
pub fn bridge_conf_updates(values: &[(String, String)]) -> Result<Vec<(String, Option<String>)>, NotInteger> {
    let marked = values.iter().any(|(key, _)| V1_MARK_KEYS.contains(&key.as_str()) || is_legacy_key(key));
    if !marked {
        return Ok(Vec::new());
    }
    let has = |key: &str| values.iter().any(|(known, _)| known == key);
    let declared = |key: &str| LEGACY_KEY_MAP.iter().position(|(old, _)| *old == key).unwrap_or(LEGACY_KEY_MAP.len());
    let mut old: Vec<&(String, String)> = values.iter().filter(|(key, _)| is_legacy_key(key)).collect();
    old.sort_by_key(|(key, _)| declared(key));
    let mut updates: Vec<(String, Option<String>)> = Vec::new();
    let mut shared_window: Option<String> = None;
    for (key, value) in old {
        put(&mut updates, key, None);
        let Some(new) = legacy_replacement(key) else { continue };
        if new == PER_HARNESS_WINDOW_DISPLAY {
            let stripped = py_strip(value);
            if !stripped.is_empty() {
                shared_window = Some(stripped.to_string());
            }
            continue;
        }
        if has(&new) {
            continue;
        }
        let moved = if USED_PCT_FROM_REMAINING.contains(&new.as_str()) {
            if py_strip(value).is_empty() {
                continue;
            }
            used_pct(key, value)?
        } else {
            value.clone()
        };
        put(&mut updates, &new, Some(moved));
    }
    if let Some(window) = shared_window {
        for harness in crate::conf_schema::HARNESS_CHOICES {
            let key = format!("harness.{harness}.ctx_window_tokens");
            if !has(&key) && !updates.iter().any(|(known, _)| *known == key) {
                put(&mut updates, &key, Some(window.clone()));
            }
        }
    }
    for key in V1_ONLY_KEYS {
        if has(key) || updates.iter().any(|(known, _)| known == key) {
            put(&mut updates, key, None);
        }
    }
    Ok(updates)
}

// ── v1.10.0 출하본 표 ──

/// 표의 행 종류.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V110Row {
    /// 하네스 칸(`*` 는 모두, copied 는 쉼표로 나눈 하네스, rendered 는 이름 차례로 정렬한 묶음).
    pub harnesses: String,
    pub path: String,
    pub sha256: String,
}

/// v1.10.0 출하본 sha256 표.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct V110Table {
    pub copied: Vec<V110Row>,
    pub rendered: Vec<V110Row>,
    /// (출하 틀 키, 내용 해시)
    pub templates: Vec<(String, String)>,
}

const ALL_HARNESSES: &str = "*";

/// 표 글을 읽는다. 꼴이 틀린 줄은 그 줄 번호와 사유.
pub fn parse_v110_table(text: &str) -> Result<V110Table, String> {
    let mut table = V110Table::default();
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cells: Vec<&str> = line.split('\t').collect();
        let [kind, harnesses, path, sha256] = cells[..] else { return Err(format!("{}째 줄: 탭 네 칸이 아니다", index + 1)) };
        if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!("{}째 줄: sha256 꼴이 아니다", index + 1));
        }
        let row = V110Row { harnesses: harnesses.to_string(), path: path.to_string(), sha256: sha256.to_string() };
        match kind {
            "copied" => table.copied.push(row),
            "rendered" => table.rendered.push(row),
            "template" => table.templates.push((row.path, row.sha256)),
            other => return Err(format!("{}째 줄: 모르는 종류 '{other}'", index + 1)),
        }
    }
    Ok(table)
}

/// 실행 파일에 넣은 v1.10.0 표.
pub fn v110_table() -> &'static V110Table {
    static TABLE: OnceLock<V110Table> = OnceLock::new();
    TABLE.get_or_init(|| parse_v110_table(V110_TABLE_TEXT).expect("빌드에 넣은 v1.10.0 표는 시험이 해석을 본다"))
}

impl V110Table {
    /// 홈 하네스의 엔진 소유 기준값 (홈 경로, sha256) — copied 는 그 하네스의 행, 그리는 문서는 정렬한 묶음의 행(없으면 `*` 행).
    pub fn engine_bases<'a>(&'a self, harnesses: &[&str]) -> Vec<(&'a str, &'a str)> {
        let mut sorted: Vec<&str> = harnesses.to_vec();
        sorted.sort_unstable();
        let combo = sorted.join(",");
        let mut bases: Vec<(&str, &str)> = self
            .copied
            .iter()
            .filter(|row| row.harnesses == ALL_HARNESSES || row.harnesses.split(',').any(|name| harnesses.contains(&name)))
            .map(|row| (row.path.as_str(), row.sha256.as_str()))
            .collect();
        let mut documents: Vec<&str> = self.rendered.iter().map(|row| row.path.as_str()).collect();
        documents.dedup();
        for path in documents {
            let rows = || self.rendered.iter().filter(move |row| row.path == path);
            if let Some(row) = rows().find(|row| row.harnesses == combo).or_else(|| rows().find(|row| row.harnesses == ALL_HARNESSES)) {
                bases.push((path, row.sha256.as_str()));
            }
        }
        bases
    }

    /// 인스턴스 소유 출하 틀 키의 v1.10.0 내용 해시.
    pub fn template_sha256(&self, key: &str) -> Option<&str> {
        self.templates.iter().find(|(known, _)| known == key).map(|(_, sha256)| sha256.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn line(text: &str) -> (String, bool) {
        let rewritten = rewrite_line(text);
        (rewritten.text, rewritten.notice)
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn updates(items: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
        items.iter().map(|(key, value)| (key.to_string(), value.map(str::to_string))).collect()
    }

    /// 경로 꼴 — 해석기 다섯과 해석기 없음, 앞 글자 조건, 인자 없는 경로도 바꾼다.
    #[test]
    fn path_form_with_interpreters() {
        for interpreter in ["python3 ", "python ", "py ", "py -3 ", "py -3.12 ", ""] {
            let text = format!("{interpreter}.project_manager/tools/board.py list --status open");
            assert_eq!(line(&text), (".project_manager/bin/pm board list --status open".to_string(), false), "{text}");
        }
        assert_eq!(line("Python backbone은 `python3 .project_manager/tools/pm_bootstrap.py`다."), ("Python backbone은 `.project_manager/bin/pm bootstrap`다.".to_string(), false));
        assert_eq!(line("  python3 .project_manager/tools/contradiction_lint.py x"), ("  .project_manager/bin/pm adr contradiction-lint x".to_string(), false));
        // 앞 글자가 경로 글자면 바꾸지 않고 알린다.
        assert_eq!(line("./.project_manager/tools/board.py list"), ("./.project_manager/tools/board.py list".to_string(), true));
        // 모르는 도구는 그대로 두고 알린다.
        assert_eq!(line("python3 .project_manager/tools/mine.py"), ("python3 .project_manager/tools/mine.py".to_string(), true));
    }

    /// 맨 이름 꼴 — 공백 뒤 글자·`-` 낱말이 올 때만 바꾸고, 인자 없는 이름 언급은 그대로 둔다.
    #[test]
    fn bare_form_needs_argument() {
        assert_eq!(line("- 잘못 claim → `board.py unclaim`."), ("- 잘못 claim → `pm board unclaim`.".to_string(), false));
        assert_eq!(line("`board.py lint --blocking` 강제"), ("`pm board lint --blocking` 강제".to_string(), false));
        assert_eq!(line("pm_handoff.py --dry-run"), ("pm handoff --dry-run".to_string(), false));
        assert_eq!(line("log에 handoff entry append(`pm_handoff.py`가 skeleton 생성)."), ("log에 handoff entry append(`pm_handoff.py`가 skeleton 생성).".to_string(), true));
        assert_eq!(line("`pm_delegate.py` cross 다"), ("`pm_delegate.py` cross 다".to_string(), true));
        assert_eq!(line("board.py 1"), ("board.py 1".to_string(), true));
        // 여러 바이트 글자 뒤의 이름(앞 글자가 맨 이름 꼴 앞자리가 아니다)도 글자 경계에서 읽는다.
        assert_eq!(line("| `tools/` | board.py·ticket_finish.py x"), ("| `tools/` | board.py·ticket_finish.py x".to_string(), true));
        assert_eq!(line("한글 board.py list"), ("한글 pm board list".to_string(), false));
    }

    /// 없어진 하위 명령·옵션·도구가 든 줄은 바꾸지 않고 알린다(하위 명령이 붙은 옵션은 그 하위 명령일 때만).
    #[test]
    fn gone_commands_are_notices() {
        for text in [
            "python3 .project_manager/tools/pm_log.py migrate   # 도입 1회",
            "board.py migrate-identity --dry-run",
            "python3 .project_manager/tools/pm_principles.py count",
            "python3 .project_manager/tools/ticket_finish.py --cluster C-x --section done",
            "python3 .project_manager/tools/ticket_finish.py --cluster C-x --repo r --slot 1",
            "python3 .project_manager/tools/pm_update.py --all-targets --dry-run",
            "python3 .project_manager/tools/pm_update.py --target=claude",
            "python3 .project_manager/tools/pm_config.py status --from x",
            "python3 .project_manager/tools/python_floor.py",
            "delegate_channel_guard.py --x",
        ] {
            assert_eq!(line(text), (text.to_string(), true), "{text}");
        }
        // 하위 명령이 다르면 같은 옵션도 바꾼다(`pm config update --from` 은 있다).
        assert_eq!(line("python3 .project_manager/tools/pm_config.py update --from x"), (".project_manager/bin/pm config update --from x".to_string(), false));
        assert_eq!(line("python3 .project_manager/tools/pm_update.py --from <upstream> --dry-run"), (".project_manager/bin/pm update --from <upstream> --dry-run".to_string(), false));
        // 명령 범위는 주석·셸 구분 앞까지다.
        assert_eq!(line("python3 .project_manager/tools/pm_log.py tail  # migrate 는 없다"), (".project_manager/bin/pm log tail  # migrate 는 없다".to_string(), false));
    }

    /// `exact` 넷은 JSON 글 토큰을 따옴표째 바꾸고 표지가 남지 않는다.
    #[test]
    fn exact_tokens() {
        let hook = |name: &str| format!(r#""\"${{CLAUDE_PROJECT_DIR}}/.project_manager/bin/pm\" --home \"${{CLAUDE_PROJECT_DIR}}\" hook claude {name}""#);
        for (old, name) in [
            (r#""${CLAUDE_PROJECT_DIR}/.claude/ctx_stop_hook.sh --git-anchor-hook""#, "git-check"),
            (r#""${CLAUDE_PROJECT_DIR}/.claude/ctx_stop_hook.sh""#, "ctx"),
            (r#""${CLAUDE_PROJECT_DIR}/.claude/delegate_channel_guard_hook.sh""#, "delegate-channel"),
        ] {
            assert_eq!(line(&format!(r#"            "command": {old},"#)), (format!(r#"            "command": {},"#, hook(name)), false));
        }
        assert_eq!(line(r#"    "command": ".claude/ctx_statusline.sh","#), (r#"    "command": ".project_manager/bin/pm --home . hook claude statusline","#.to_string(), false));
        // exact 가 아닌 같은 낱말(인용 밖)은 표지로 남는다.
        assert_eq!(line("ctx_stop_hook.sh 를 부른다"), ("ctx_stop_hook.sh 를 부른다".to_string(), true));
    }

    /// 사용자 줄은 그대로이고 알리지 않는다.
    #[test]
    fn user_lines_untouched() {
        for text in ["python3 manage.py runserver", "my-board.py x", "python3 -m pytest tests/ -q", "board.pyc x", "`.project_manager/bin/pm board list`"] {
            assert_eq!(line(text), (text.to_string(), false), "{text}");
        }
    }

    /// 줄 끝 보존(LF·CRLF·끝 줄 끝 없음)과 두 번 적용, 알림 줄 번호.
    #[test]
    fn text_keeps_line_endings_and_is_idempotent() {
        let text = "a\r\npython3 .project_manager/tools/board.py list\r\nPYTHONUTF8=1 x\nboard.py show T-1";
        let once = rewrite_text(text);
        assert_eq!(once.text, "a\r\n.project_manager/bin/pm board list\r\nPYTHONUTF8=1 x\npm board show T-1");
        assert_eq!((once.changed, once.notices.clone()), (2, vec![3]));
        let twice = rewrite_text(&once.text);
        assert_eq!((twice.text.as_str(), twice.changed, twice.notices), (once.text.as_str(), 0, vec![3]));
        assert_eq!(rewrite_text("x\n").text, "x\n");
        // 어느 글자 사이에서도 멈추지 않는다(여러 바이트 글자를 꼴 앞뒤·가운데에 둔다).
        for around in ["", "·", "한", "`", " ", "é."] {
            for core in [".project_manager/tools/board.py list", "board.py list", "py -3.1·", "python3 ·", ".project_manager/tools/·.py", "board·.py x", "ctx_stop_hook.sh"] {
                let text = format!("{around}{core}{around}{core}{around}");
                assert_eq!(rewrite_text(&rewrite_text(&text).text).text, rewrite_text(&text).text, "{text}");
            }
        }
        assert_eq!(rewrite_text("").changed, 0);
    }

    /// 해석기가 앞에 남게 되는 자리는 바꾸지 않고 알린다 — 인식 목록 밖 해석기 이름·경로·옵션 붙은 해석기, `py` 런처, 해석기 뒤 맨 이름 꼴.
    /// 인식 목록 해석기 바로 뒤 경로 꼴과 환경 변수 대입 뒤는 지금처럼 바꾼다.
    #[test]
    fn interpreter_left_before_pm_is_notice() {
        for text in [
            "python3.11 .project_manager/tools/board.py list --status open",
            "/usr/bin/python3 .project_manager/tools/pm_log.py tail",
            "python3 -B .project_manager/tools/board.py show T-0001",
            "    \"Bash(python3.11 .project_manager/tools/board.py *)\",",
            "python3 board.py list --status open",
            "py -3 pm_log.py tail",
            "PY -3.12 -B .project_manager/tools/board.py list",
            r"C:\Python311\python.exe .project_manager/tools/board.py list",
            "`python3.12 board.py list`",
            "python3 -B board.py list",
        ] {
            assert_eq!(line(text), (text.to_string(), true), "{text}");
        }
        assert_eq!(line("Bash(python3 .project_manager/tools/board.py *)"), ("Bash(.project_manager/bin/pm board *)".to_string(), false));
        // 환경 변수 대입은 해석기가 아니라 바꾸고, 대응표 표지(`PYTHONUTF8`)로 알린다.
        assert_eq!(line("PYTHONUTF8=1 board.py list"), ("PYTHONUTF8=1 pm board list".to_string(), true));
        assert_eq!(line("uv run -q board.py list"), ("uv run -q pm board list".to_string(), false));
    }

    /// 역사선 경로 꼴은 바꾸지 않고 알린다.
    #[test]
    fn backslash_path_is_notice() {
        let text = r"py -3 .project_manager\tools\board.py list";
        assert_eq!(line(text), (text.to_string(), true));
    }

    /// local.conf 옮김 — 남은 % → 쓴 %, 새 키가 있으면 옛 줄만 지움, 대체 없는 키 지움, v1 전용 키 지움, 표에서 뒤 이름이 이김.
    #[test]
    fn conf_moves_and_removals() {
        let values = pairs(&[
            ("ctx_nudge_pct", "30"),
            ("ctx_stop_pct", "15"),
            ("ctx.precompact_at_pct", "85"),
            ("session", "s"),
            ("py", "python3"),
            ("upstream_rev", "abc"),
            ("project_name", "x"),
            ("delegate_enabled", "true"),
            ("project.name", "y"),
        ]);
        assert_eq!(
            bridge_conf_updates(&values).unwrap(),
            updates(&[
                ("delegate_enabled", None),
                ("delegate.enabled", Some("true")),
                ("ctx_nudge_pct", None),
                ("ctx.checkpoint_at_pct", Some("70")),
                ("ctx_stop_pct", None),
                ("upstream_rev", None),
                ("upstream.rev", None),
                ("project_name", None),
                ("py", None),
                ("runtime.py", None),
                ("session", None),
            ])
        );
        // 같은 새 키는 표에서 뒤에 선언된 이름이 이긴다.
        let both = pairs(&[("review_rounds_max", "1"), ("external_review_wave_budget", "2"), ("additional_reviewer.wave_budget", "3")]);
        assert_eq!(
            bridge_conf_updates(&both).unwrap(),
            updates(&[
                ("external_review_wave_budget", None),
                ("additional_reviewer.session_budget", Some("3")),
                ("additional_reviewer.wave_budget", None),
                ("review_rounds_max", None),
                ("additional_reviewer.rounds_max", Some("1")),
            ])
        );
    }

    /// 정수가 아닌 남은 % 값은 쓰기 전에 멈춘다(새 키가 이미 있으면 버려질 값이라 보지 않는다).
    #[test]
    fn conf_not_integer() {
        assert_eq!(bridge_conf_updates(&pairs(&[("ctx_nudge_pct", "abc")])), Err(NotInteger { key: "ctx_nudge_pct".into(), value: "abc".into() }));
        assert_eq!(bridge_conf_updates(&pairs(&[("ctx.stop_pct", "1.5")])).unwrap_err().key, "ctx.stop_pct");
        assert_eq!(
            bridge_conf_updates(&pairs(&[("ctx_nudge_pct", "abc"), ("ctx.checkpoint_at_pct", "60")])).unwrap(),
            updates(&[("ctx_nudge_pct", None)])
        );
        assert_eq!(bridge_conf_updates(&pairs(&[("ctx_nudge_pct", " ")])).unwrap(), updates(&[("ctx_nudge_pct", None)]));
    }

    /// 공통 한도는 하네스 셋의 빈 자리에 가고, 하네스 전용 옛 키가 이긴다.
    #[test]
    fn conf_shared_window() {
        let values = pairs(&[("ctx_window_tokens", "200000"), ("ctx_window_tokens_codex", "300000"), ("harness.opencode.ctx_window_tokens", "1")]);
        assert_eq!(
            bridge_conf_updates(&values).unwrap(),
            updates(&[
                ("ctx_window_tokens", None),
                ("ctx_window_tokens_codex", None),
                ("harness.codex.ctx_window_tokens", Some("300000")),
                ("harness.claude.ctx_window_tokens", Some("200000")),
            ])
        );
    }

    /// v1 전용 키(`runtime.py`·`upstream.*`)만 있어도 지우고, 표지 키가 없으면 `upstream.path` 를 둔다(빈 목록).
    #[test]
    fn conf_v1_only_and_unmarked() {
        let v1 = pairs(&[("runtime.py", "python3"), ("upstream.path", "/x"), ("upstream.rev", "a"), ("upstream.seen_rev", "b"), ("project.name", "p")]);
        assert_eq!(
            bridge_conf_updates(&v1).unwrap(),
            updates(&[("runtime.py", None), ("upstream.path", None), ("upstream.rev", None), ("upstream.seen_rev", None)])
        );
        assert_eq!(bridge_conf_updates(&pairs(&[("upstream.path", "../pm"), ("project.name", "p")])).unwrap(), Vec::new());
        assert_eq!(bridge_conf_updates(&[]).unwrap(), Vec::new());
    }

    /// 대응표 — 해석, 종류별 행 수, 도구 이름 겹침 없음.
    #[test]
    fn command_map_parses() {
        let map = parse_command_map(COMMAND_MAP_TEXT).unwrap();
        assert_eq!((map.tools.len(), map.gone_tools.len(), map.gone_subs.len(), map.gone_args.len(), map.exact.len(), map.marks.len()), (16, 2, 3, 20, 4, 14));
        let names: BTreeSet<&str> = map.tools.iter().map(|(old, _)| old.as_str()).chain(map.gone_tools.iter().map(String::as_str)).collect();
        assert_eq!(names.len(), 18);
        assert!(map.gone_subs.iter().map(|(tool, _)| tool).chain(map.gone_args.iter().map(|(tool, _, _)| tool)).all(|tool| names.contains(tool.as_str())));
        assert!(parse_command_map("tool\tx").unwrap_err().starts_with("1째 줄"));
        assert!(parse_command_map("odd\tx\ty").is_err());
    }

    /// v1.10.0 표 — 행 수 0 아님, 경로 겹침 없음, 그리는 문서 넷 × 다섯 묶음, 틀 9행, 묶음 고르기.
    #[test]
    fn v110_table_parses() {
        let table = parse_v110_table(V110_TABLE_TEXT).unwrap();
        assert!(!table.copied.is_empty());
        let copied: BTreeSet<&str> = table.copied.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(copied.len(), table.copied.len());
        let documents: BTreeSet<&str> = table.rendered.iter().map(|row| row.path.as_str()).collect();
        assert_eq!((documents.len(), table.rendered.len(), table.templates.len()), (4, 20, 9));
        assert!(documents.iter().all(|path| !copied.contains(path)));
        let role = ".project_manager/wiki/pm_role.md";
        let base = |harnesses: &[&str]| table.engine_bases(harnesses).into_iter().find(|(path, _)| *path == role).unwrap().1.to_string();
        assert_eq!(base(&["claude"]), base(&["claude", "opencode"]));
        assert_ne!(base(&["claude", "opencode", "codex"]), base(&["claude"]));
        assert_eq!(base(&["codex", "claude", "opencode"]), base(&["claude", "opencode", "codex"]));
        assert!(table.engine_bases(&["codex"]).iter().all(|(path, _)| !path.starts_with(".claude/")));
        assert!(table.template_sha256("templates/claude_code/CLAUDE.lite.md").is_some());
        assert!(parse_v110_table("copied\t*\tx\tnothex").is_err());
    }

    /// 판 읽기와 v1.10 판 꼴.
    #[test]
    fn engine_rev() {
        assert_eq!(v1_engine_rev("\"\"\"doc\"\"\"\nENGINE_REV = \"v1.10.0\"\r\nX = 1\n"), Some("v1.10.0"));
        assert_eq!(v1_engine_rev("X = 1\n"), None);
        assert!(is_v110("v1.10.0") && is_v110("v1.10.12"));
        assert!(!is_v110("v1.9.3") && !is_v110("v1.10.") && !is_v110("v1.100.0") && !is_v110("v1.10.0-rc1"));
    }
}
