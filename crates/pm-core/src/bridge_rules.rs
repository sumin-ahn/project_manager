//! v1.11.x 홈을 v2 로 올리는 다리(R9-02·R9-03, N4)의 순수 규칙 — 판 읽기, 명령 줄 바꾸기(U2 C), local.conf 옮김·지움(v1.10 구표기 키 표는
//! 여기에만 있다. 1.11 의 기록 꼴은 1.10 과 같다), v1.11.0 출하본 sha256 표, 옛 log 나누기와 기록 옛 꼴 바꾸기(위임 기록 묶음 칸, 리뷰
//! 라운드 기록, Codex 관측 줄), 1.11 이 아닌 v1 홈의 멈춤 글, 1.11 넘어가기가 넘기는 변경 목록과 남기는 자리, Windows 진입 스크립트의 채움
//! 본문.
//!
//! 자료 둘은 실행 파일에 넣는다: 명령 줄 대응표 `bridge_command_map.tsv`(R9-08 의 문서 표기 고침도 읽는 단일 기준)와 v1.11.0 출하본
//! 표 `bridge_v111_sha256.tsv`. 둘 다 v2.1.0 에서 다리와 함께 지운다. 자료 해석 실패는 시험이 막는다(실행 중 해석은 빌드에 넣은 자료다).
//!
//! 줄 바꾸기는 한 줄(줄 끝 문자 뺀 글)에 차례로 적용한다: `exact` 토큰 → 경로 꼴(`[해석기 ].project_manager/tools/<도구>.py`) → 맨 이름
//! 꼴(`<도구>.py <인자>`). 없어진 도구·하위 명령·옵션이면 바꾸지 않는다. 인식 목록 밖 해석기(`python3.11`, `/usr/bin/python3`,
//! `python3 -B` 꼴)가 앞에 남게 되는 자리도 바꾸지 않는다(돌지 않는 줄을 만들지 않는다). 바꾼 뒤에도 표지가 남으면 알림이다. 두 번 적용해도
//! 같다.

use crate::adapter_judgment::content_sha256;
use crate::reviewer_budget::{recorded_round_outcomes, session_budget_frame_corruption, session_budget_spent_corruption, SESSION_BUDGET_SECTION_KEY};
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{loads, JValue, JsonErrorKind};
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// v1 엔진 표지 파일(홈 상대). 판 읽기와 다리 중간 판정에 쓴다. B01 이 마지막에 지운다.
pub const V1_ENGINE_INIT_REL: &str = ".project_manager/tools/pm_engine/__init__.py";
/// v1 엔진 사본 폴더(홈 상대).
pub const V1_TOOLS_REL: &str = ".project_manager/tools";
/// v1.11.0 출하본 표의 판(기록 항목의 `version`).
pub const V111_TABLE_VERSION: &str = "v1.11.0";
const ENGINE_REV_HEAD: &str = "ENGINE_REV = \"";
const V111_PREFIX: &str = "v1.11.";

const COMMAND_MAP_TEXT: &str = include_str!("bridge_command_map.tsv");
const V111_TABLE_TEXT: &str = include_str!("bridge_v111_sha256.tsv");

/// 경로 꼴의 머리와 꼬리.
const TOOLS_PATH_HEAD: &str = ".project_manager/tools/";
const PY_SUFFIX: &str = ".py";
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

/// `v1.11.<수>` 꼴인가.
pub fn is_v111(rev: &str) -> bool {
    rev.strip_prefix(V111_PREFIX).is_some_and(|patch| !patch.is_empty() && patch.bytes().all(|byte| byte.is_ascii_digit()))
}

// ── 1.11 이 아닌 v1 홈의 멈춤 글(R1) ──

/// 멈춤 줄 안내가 1.11.0 태그를 받는 폴더 이름(`.project_manager/.local` 아래). 다리 클론 단계가 남은 것을 지운다.
pub const V111_CHECKOUT_DIR: &str = "pm-v1.11.0";
/// 1.11 이 받은 pm 을 두는 임시 폴더 이름 머리(`.project_manager/.local` 아래).
pub const V2_STAGING_PREFIX: &str = "pm-v2-";
/// 1.11 같은 실행 넘어가기가 `--v1-dirty` 로 넘기는 목록 파일 이름(`.project_manager/.local` 아래).
pub const V1_DIRTY_LIST_NAME: &str = "v1-dirty.json";
/// 목록 파일의 경로 배열 키.
const V1_DIRTY_KEY: &str = "dirty";
/// 1.11.0 태그와 그 저장소(받는 곳 기본값 `DEFAULT_RELEASE_BASE` 의 저장소, 시험이 맞춘다).
const V111_TAG: &str = "v1.11.0";
const V1_REPOSITORY: &str = "https://github.com/sumin-ahn/project_manager.git";
const LOCAL_REL: &str = ".project_manager/.local";
/// 표지 파일이 없거나 판 줄이 없는 홈의 판 글.
const UNKNOWN_REV: &str = "판 모름";

/// 1.x 홈을 1.11 로 보내는 두 명령 글. 멈춤 줄 넷(뿌리·템플릿 셋 manifest 첫 줄)의 명령 부분과 같은 글자다.
pub fn v1_stop_tail() -> String {
    let checkout = format!("{LOCAL_REL}/{V111_CHECKOUT_DIR}");
    format!(
        "1.x 홈은 pm 1.11.0 을 거쳐 넘어간다. 이 홈 뿌리에서 차례로 실행한다: 1) git clone -q --single-branch -b {V111_TAG} {V1_REPOSITORY} {checkout} 2) ./pm-update.sh --from {checkout} (Windows PowerShell 은 ./pm-update.cmd)"
    )
}

/// R1 — 1.11 판이 아닌 v1 홈의 거절 글(`rev` 는 표지 파일의 `ENGINE_REV`, 없으면 판 모름). 다시 돌리기 줄은 붙이지 않는다.
pub fn v1_stop_guide(rev: Option<&str>) -> String {
    format!("[중단] 이 홈의 v1 엔진은 {} 이다(다리는 v1.11.x 만 받는다). {}", rev.unwrap_or(UNKNOWN_REV), v1_stop_tail())
}

/// 1.11 넘어가기가 `.project_manager/.local` 바로 아래에 남기는 항목인가(받은 1.11 폴더, 받은 pm 임시 폴더, 목록 파일).
pub fn is_handover_leftover(name: &str) -> bool {
    name == V111_CHECKOUT_DIR || name.starts_with(V2_STAGING_PREFIX) || name == V1_DIRTY_LIST_NAME
}

/// 목록 파일 글 — `dirty` 문자열 배열이 든 JSON 객체(다른 키는 받는다). 꼴이 틀리면 Err.
pub fn parse_v1_dirty(text: &str) -> Result<Vec<String>, String> {
    let document = loads(text).map_err(|error| error.to_string())?;
    let JValue::Obj(_) = &document else { return Err("객체가 아니다".to_string()) };
    let Some(JValue::Arr(items)) = document.get(V1_DIRTY_KEY) else { return Err(format!("{V1_DIRTY_KEY} 배열이 없다")) };
    items.iter().map(|item| item.as_str().map(str::to_string).ok_or_else(|| format!("{V1_DIRTY_KEY} 에 문자열 아닌 원소가 있다"))).collect()
}

/// R2 가 보는 커밋 안 된 변경 — 1.11 이 넘긴 목록, 또는 git 상태(바뀐·추적 안 된 경로)와 추적 집합.
pub enum DirtySource<'a> {
    Listed(&'a [String]),
    Status { dirty: &'a BTreeSet<String>, tracked: &'a BTreeSet<String> },
}

/// R2 — 막는 경로(정렬). 목록이면 목록 경로 가운데 엔진 사본 폴더 아래이거나 다리 대상인 것. git 상태면 엔진 사본 폴더 아래는 추적 안 된
/// 것(추적 파일 수정은 다리가 폴더째 지운다), 그 밖은 다리 대상인 것.
pub fn dirty_blocked(source: DirtySource<'_>, targets: &BTreeSet<String>) -> Vec<String> {
    let blocked: BTreeSet<&String> = match source {
        DirtySource::Listed(listed) => listed.iter().filter(|rel| rel.starts_with(TOOLS_PATH_HEAD) || targets.contains(*rel)).collect(),
        DirtySource::Status { dirty, tracked } => {
            dirty.iter().filter(|rel| if rel.starts_with(TOOLS_PATH_HEAD) { !tracked.contains(*rel) } else { targets.contains(*rel) }).collect()
        }
    };
    blocked.into_iter().cloned().collect()
}

// ── Windows 진입 스크립트의 채움 본문(B06) ──

/// 다리가 Windows 에서 채움 본문으로 바꾸고 다음 맞춤 갈래 명령이 지우는 진입 스크립트(홈 뿌리). v2.1.0 에서 다리와 함께 지운다.
pub const ENTRY_STUB_SCRIPTS: [&str; 2] = ["pm-config.cmd", "pm-update.cmd"];
const ENTRY_STUB_HEAD: &str = "@echo off\r\n";
/// 돌고 있는 cmd 가 다시 읽는 자리를 빈 줄로 덮는 줄 수(PM 실측 M11).
const ENTRY_STUB_BLANK_LINES: usize = 2048;
const ENTRY_STUB_BLANK: &str = "\r\n";
const ENTRY_STUB_TAIL: &str = "exit /b %ERRORLEVEL%\r\n";

/// 채움 본문 — `@echo off`, 빈 줄 2,048개, `exit /b %ERRORLEVEL%`(모두 CRLF, ASCII 4,129바이트). 돌고 있는 `.cmd` 를 이 본문으로 덮으면
/// cmd 는 출력 없이 자식의 종료 코드로 끝난다.
pub fn entry_stub_text() -> String {
    let mut text = String::from(ENTRY_STUB_HEAD);
    text.push_str(&ENTRY_STUB_BLANK.repeat(ENTRY_STUB_BLANK_LINES));
    text.push_str(ENTRY_STUB_TAIL);
    text
}

/// 채움 본문의 바이트(`entry_stub_text` 와 같다).
pub fn entry_stub_bytes() -> Vec<u8> {
    entry_stub_text().into_bytes()
}

/// 채움 본문인가 — 줄 끝을 뺀 내용으로 견준다(줄 끝 속성 없는 저장소를 받은 PC 는 LF 로 받는다, PM-1).
pub fn is_entry_stub(bytes: &[u8]) -> bool {
    content_sha256(bytes) == content_sha256(&entry_stub_bytes())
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
        out.push_str(&format!("{BARE_PM} {new}"));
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

/// `_PER_HARNESS_WINDOW_DISPLAY` — 공통 한도 옛 키 둘이 가는 자리의 표시 이름.
pub const PER_HARNESS_WINDOW_DISPLAY: &str = "harness.<name>.ctx_window_tokens";

/// v1.10 `LEGACY_KEY_MAP` — 구표기 키와 새 이름(None 은 대체 없이 제거). 선언 순서 그대로. 엔진은 이 키를 모르는 키로 보고, 다리만
/// 옮긴다(`upstream`·`upstream_rev`·`upstream_seen_rev` 별칭은 다리가 v1 local.conf 의 그 키를 지우는 데 쓴다).
pub const LEGACY_KEY_MAP: &[(&str, Option<&str>)] = &[
    ("delegate_enabled", Some("delegate.enabled")),
    ("delegate_timeout", Some("delegate.timeout")),
    ("delegate_idle_timeout", Some("delegate.idle_timeout")),
    ("additional_reviewer.enabled", None),
    ("additional_reviewer_enabled", None),
    ("external_review_enabled", None),
    ("additional_reviewer_round_limit", None),
    ("external_review_round_limit", None),
    ("external_review_incomplete_round_limit", Some("additional_reviewer.incomplete_rounds_max")),
    ("additional_reviewer_incomplete_round_limit", Some("additional_reviewer.incomplete_rounds_max")),
    ("external_review_wave_budget", Some("additional_reviewer.session_budget")),
    ("additional_reviewer_wave_budget", Some("additional_reviewer.session_budget")),
    ("additional_reviewer.wave_budget", Some("additional_reviewer.session_budget")),
    ("review_rounds_max", Some("additional_reviewer.rounds_max")),
    ("review_paths", Some("additional_reviewer.paths")),
    ("review_denylist_extra", None),
    ("external_review_timeout", Some("additional_reviewer.timeout")),
    ("external_review_idle_timeout", Some("additional_reviewer.idle_timeout")),
    ("external_review_progress_signal", Some("additional_reviewer.progress_signal")),
    ("reviewer_env_keep_extra", None),
    ("reviewer_home_artifacts_extra", None),
    ("reviewer_cmd", None),
    ("opencode_pro_model", Some("harness.opencode.pro_model")),
    ("ctx_nudge_pct", Some("ctx.checkpoint_at_pct")),
    ("ctx_stop_pct", Some("ctx.precompact_at_pct")),
    ("ctx_window_tokens", Some(PER_HARNESS_WINDOW_DISPLAY)),
    ("ctx.nudge_pct", Some("ctx.checkpoint_at_pct")),
    ("ctx.stop_pct", Some("ctx.precompact_at_pct")),
    ("ctx.checkpoint_pct", Some("ctx.checkpoint_at_pct")),
    ("ctx.precompact_pct", Some("ctx.precompact_at_pct")),
    ("ctx.window_tokens", Some(PER_HARNESS_WINDOW_DISPLAY)),
    ("regression_min_collected", None),
    ("upstream", Some("upstream.path")),
    ("upstream_rev", Some("upstream.rev")),
    ("upstream_seen_rev", Some("upstream.seen_rev")),
    ("project_name", Some("project.name")),
    ("project_tagline", Some("project.tagline")),
    ("project_root", None),
    ("project.root", None),
    ("date", Some("project.date")),
    ("py", Some("runtime.py")),
    ("user", Some("identity.user")),
    ("session", None),
    ("prefix", None),
    ("delegate.code-reviewer.rounds_max", None),
    ("diff_cap.small", None),
    ("diff_cap.medium", None),
    ("diff_cap.large", None),
];
/// 하네스 이름이 붙는 옛 접미 표기(`ctx_window_tokens_<harness>`).
pub const LEGACY_SUFFIX_PREFIX: &str = "ctx_window_tokens_";

/// `legacy_replacement` — 구표기 키의 새 이름(대체 없는 키와 구표기가 아닌 키는 None).
pub fn legacy_replacement(key: &str) -> Option<String> {
    if let Some((_, new)) = LEGACY_KEY_MAP.iter().find(|(old, _)| *old == key) {
        return new.map(str::to_string);
    }
    let harness = py_strip(key.strip_prefix(LEGACY_SUFFIX_PREFIX)?);
    (!harness.is_empty()).then(|| format!("harness.{harness}.ctx_window_tokens"))
}

/// `is_legacy_key` — v1.10 구표기 키인가.
pub fn is_legacy_key(key: &str) -> bool {
    LEGACY_KEY_MAP.iter().any(|(old, _)| *old == key) || (key.starts_with(LEGACY_SUFFIX_PREFIX) && key.len() > LEGACY_SUFFIX_PREFIX.len())
}

/// v1 전용 키(다리가 지운다).
pub const V1_ONLY_KEYS: [&str; 4] = ["runtime.py", "upstream.path", "upstream.rev", "upstream.seen_rev"];
/// v1 표지 키(LEGACY_KEY_MAP 옛 이름과 `ctx_window_tokens_<하네스>` 밖의 것). `upstream.path` 는 v2 개발 checkout 값이라 표지가 아니다.
const V1_MARK_KEYS: [&str; 3] = ["runtime.py", "upstream.rev", "upstream.seen_rev"];
/// 남은 % 에서 쓴 % 로 바뀌는 새 키(v1.10.0 `_USED_PCT_FROM_REMAINING`).
const USED_PCT_FROM_REMAINING: [&str; 2] = ["ctx.checkpoint_at_pct", "ctx.precompact_at_pct"];
const PCT_MAX: i64 = 100;

/// local.conf 에 v1 표지 키(`runtime.py`, `upstream.rev`, `upstream.seen_rev`)가 하나라도 있는가 — 클론 단계 첫머리(C1 앞)의 v1 클론 판정.
pub fn v1_marked(values: &[(String, String)]) -> bool {
    values.iter().any(|(key, _)| V1_MARK_KEYS.contains(&key.as_str()))
}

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
        for harness in crate::ctx_recovery::CtxHarness::ALL {
            let key = format!("harness.{}.ctx_window_tokens", harness.as_str());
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

// ── v1.11.0 출하본 표 ──

/// 표의 행 종류.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V111Row {
    /// 하네스 칸(`*` 는 모두, copied 는 쉼표로 나눈 하네스, rendered 는 이름 차례로 정렬한 묶음).
    pub harnesses: String,
    pub path: String,
    pub sha256: String,
}

/// v1.11.0 출하본 sha256 표.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct V111Table {
    pub copied: Vec<V111Row>,
    pub rendered: Vec<V111Row>,
    /// (출하 틀 키, 내용 해시)
    pub templates: Vec<(String, String)>,
}

const ALL_HARNESSES: &str = "*";

/// 표 글을 읽는다. 꼴이 틀린 줄은 그 줄 번호와 사유.
pub fn parse_v111_table(text: &str) -> Result<V111Table, String> {
    let mut table = V111Table::default();
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cells: Vec<&str> = line.split('\t').collect();
        let [kind, harnesses, path, sha256] = cells[..] else { return Err(format!("{}째 줄: 탭 네 칸이 아니다", index + 1)) };
        if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!("{}째 줄: sha256 꼴이 아니다", index + 1));
        }
        let row = V111Row { harnesses: harnesses.to_string(), path: path.to_string(), sha256: sha256.to_string() };
        match kind {
            "copied" => table.copied.push(row),
            "rendered" => table.rendered.push(row),
            "template" => table.templates.push((row.path, row.sha256)),
            other => return Err(format!("{}째 줄: 모르는 종류 '{other}'", index + 1)),
        }
    }
    Ok(table)
}

/// 실행 파일에 넣은 v1.11.0 표.
pub fn v111_table() -> &'static V111Table {
    static TABLE: OnceLock<V111Table> = OnceLock::new();
    TABLE.get_or_init(|| parse_v111_table(V111_TABLE_TEXT).expect("빌드에 넣은 v1.11.0 표는 시험이 해석을 본다"))
}

impl V111Table {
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

    /// 인스턴스 소유 출하 틀 키의 v1.11.0 내용 해시.
    pub fn template_sha256(&self, key: &str) -> Option<&str> {
        self.templates.iter().find(|(known, _)| known == key).map(|(_, sha256)| sha256.as_str())
    }
}

// ── 옛 log 나누기(B15) ──

/// v1.10.0 `pm_log.py migrate` 가 옮긴 옛 log 앞에 붙이던 머리 두 문단(바이트 그대로).
pub const LEGACY_LOG_ARCHIVE_HEAD: &str =
    "# Log archive 0000 (legacy — 마이그레이션 이전 단일 log.md)\n\n> 구조 전환 전의 기존 `log.md` 를 그대로 옮겨 확정. 수정 금지. 이후 새 entry 는 `log/current.md`.\n\n";
/// log 첫 항목 머리의 앞.
const LOG_ENTRY_HEAD: &str = "\n## [";

/// `archive/0000-legacy.md` 의 글 — 머리 + 옛 log 원문(줄 끝 그대로).
pub fn legacy_log_archive(old_log: &str) -> String {
    format!("{LEGACY_LOG_ARCHIVE_HEAD}{old_log}")
}

/// 내장 씨앗 `log/current.md` 의 머리 — 첫 `\n## [` 앞(끝 `\n` 포함). 항목 줄이 없으면 씨앗 전체.
pub fn current_log_header(seed: &str) -> &str {
    match seed.find(LOG_ENTRY_HEAD) {
        Some(at) => &seed[..at + 1],
        None => seed,
    }
}

// ── 위임 기록 묶음 칸(B27) ──

/// 묶음 칸 없는 v1.10 위임 행에 채우는 묶음 — 옛 사본 자리 `<뿌리>/<티켓>/<run_id>` 는 티켓 하나짜리 묶음과 같다.
pub fn old_row_cluster(ticket: &str) -> String {
    format!("C-{ticket}")
}

/// 묶음 칸을 채운 끝나지 않은 옛 위임을 다리가 닫는 사유(Rust 놓기와 같은 덧붙이기 행의 `discard_reason`).
pub const BRIDGE_CLOSE_REASON: &str = "v1.10 옛 꼴 위임이라 다리가 닫음(돌려받으려면 다시 준비)";

// ── Codex 관측 줄(B32) ──

/// Python 은 읽고 Rust 는 읽지 못하는 JSON 줄인가(겹침 상한 초과, 짝 없는 대리 코드). 깨진 JSON 은 두 판 모두 건너뛰므로 아니다.
pub fn rust_unreadable_json_line(line: &str) -> bool {
    matches!(loads(line), Err(error) if error.kind != JsonErrorKind::Invalid)
}

// ── 리뷰 라운드 기록(B28~B31) ──

/// 리뷰 라운드 기록 변환 결과 — acked_through 지운 항목 수, `sequence` 를 채운 행 수, count 를 맞춘 항목(티켓, 옛 count, 새 count), 채운 예약
/// 행 수, 고친 예산 절 칸.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoundNotes {
    pub acked: usize,
    pub numbered: usize,
    pub counts: Vec<(String, i64, i64)>,
    pub filled: usize,
    pub budget: Vec<String>,
}

impl RoundNotes {
    /// 바꾼 것이 있는가.
    pub fn changed(&self) -> bool {
        self.acked + self.numbered + self.counts.len() + self.budget.len() > 0
    }
}

/// 폐지 칸(옛 라운드 연장 승인).
const RETIRED_ACK_FIELD: &str = "acked_through";
/// 예산 절을 통째로 바꿨을 때의 표기.
const BUDGET_REPLACED: &str = "절 다시 만듦";

/// 객체의 칸 하나를 넣거나 바꾼다(넣은 차례 보존).
fn put_key(pairs: &mut Vec<(String, JValue)>, key: &str, value: JValue) {
    match pairs.iter_mut().find(|(name, _)| name == key) {
        Some(slot) => slot.1 = value,
        None => pairs.push((key.to_string(), value)),
    }
}

/// 옛 자리(슬롯) 리뷰 라운드 기록을 지금 기록에 합친다 — 지금 기록에 없는 리뷰 집계 티켓 키만 옮긴다(v1.10 `_inherit_legacy_round_entry`
/// 규칙). 예산 절(`wave`)은 옮기지 않는다. (옮긴 키, 이미 있어 둔 키). 옛 기록이 객체가 아니면 그 꼴을 적은 글.
pub fn merge_old_round_records(current: &mut JValue, old: &JValue) -> Result<(Vec<String>, Vec<String>), String> {
    let JValue::Obj(old_pairs) = old else { return Err(format!("최상위가 {} 다", crate::reviewer_budget::python_type_name(old))) };
    let JValue::Obj(current_pairs) = current else { return Err(format!("지금 기록의 최상위가 {} 다", crate::reviewer_budget::python_type_name(current))) };
    let (mut moved, mut kept) = (Vec::new(), Vec::new());
    for (key, entry) in old_pairs {
        if key == SESSION_BUDGET_SECTION_KEY {
            continue;
        }
        if current_pairs.iter().any(|(name, _)| name == key) {
            kept.push(key.clone());
        } else {
            current_pairs.push((key.clone(), entry.clone()));
            moved.push(key.clone());
        }
    }
    Ok((moved, kept))
}

/// 예약 행 하나(채운 행) — 마감된 판정 행.
fn filled_row(id: String, sequence: i128, at: &str) -> JValue {
    JValue::Obj(vec![
        ("id".into(), JValue::Str(id)),
        ("number".into(), JValue::Int(sequence)),
        ("sequence".into(), JValue::Int(sequence)),
        ("started_at".into(), JValue::Str(at.into())),
        ("target_rev".into(), JValue::Null),
        ("deadline".into(), JValue::Null),
        ("finished_at".into(), JValue::Str(at.into())),
        ("verdict".into(), JValue::Bool(true)),
    ])
}

/// 리뷰 집계 티켓 항목 하나(B29~B31). records 칸이 없거나 배열이 아니면(null·객체·글·수) 예약 행 0개로 본다 — 두 판의 읽는 쪽이 그 값을
/// 빈 목록으로 읽고, v1.10 은 그런 항목의 count 를 판정으로 셌다(예약 행 이전 꼴 `{acked_through, count}`). 모자란 행을 채울 때만 records 칸을
/// 배열로 만든다. 객체가 아닌 항목, 객체가 아닌 예약 행이 든 records(count 를 맞추지 않음), 정수가 아니거나 i64 밖인 count 는 두어 읽는 쪽의
/// 엔진 오류로 남긴다.
fn convert_entry<E>(name: &str, entry: &mut JValue, at: &str, new_id: &mut dyn FnMut() -> Result<String, E>, notes: &mut RoundNotes) -> Result<(), E> {
    let JValue::Obj(pairs) = entry else { return Ok(()) };
    let before = pairs.len();
    pairs.retain(|(key, _)| key != RETIRED_ACK_FIELD);
    if pairs.len() != before {
        notes.acked += 1;
    }
    let entry_sequence = pairs.iter().find(|(key, _)| key == "sequence").and_then(|(_, value)| value.as_int()).unwrap_or(0);
    let count = pairs.iter().find(|(key, _)| key == "count").map(|(_, value)| value.clone());
    let mut highest = entry_sequence;
    let mut reserved = 0;
    if let Some(JValue::Arr(rows)) = pairs.iter_mut().find(|(key, _)| key == "records").map(|(_, value)| value) {
        for row in rows.iter_mut() {
            if let JValue::Obj(fields) = row {
                if !fields.iter().any(|(key, _)| key == "sequence") {
                    if let Some(number) = fields.iter().find(|(key, _)| key == "number").map(|(_, value)| value.clone()) {
                        fields.push(("sequence".into(), number));
                        notes.numbered += 1;
                    }
                }
            }
        }
        if rows.iter().any(|row| !matches!(row, JValue::Obj(_))) {
            return Ok(());
        }
        reserved = rows.len() as i64;
        highest = rows.iter().filter_map(|row| row.get("sequence").and_then(JValue::as_int)).fold(highest, i128::max);
    }
    let Some(count) = count.as_ref().and_then(JValue::as_int).and_then(|count| i64::try_from(count).ok()) else { return Ok(()) };
    if count < reserved {
        put_key(pairs, "count", JValue::Int(reserved.into()));
        notes.counts.push((name.to_string(), count, reserved));
        return Ok(());
    }
    let missing = count - reserved;
    if missing == 0 || highest.checked_add(i128::from(missing)).is_none() {
        return Ok(());
    }
    let mut filled = Vec::new();
    for offset in 1..=i128::from(missing) {
        filled.push(filled_row(new_id()?, highest + offset, at));
    }
    notes.filled += filled.len();
    match pairs.iter_mut().find(|(key, _)| key == "records").map(|(_, value)| value) {
        Some(JValue::Arr(rows)) => {
            rows.splice(0..0, filled);
        }
        _ => put_key(pairs, "records", JValue::Arr(filled)),
    }
    put_key(pairs, "sequence", JValue::Int(highest + i128::from(missing)));
    notes.counts.push((name.to_string(), count, count));
    Ok(())
}

/// 예산 절(`wave`, T-1134 6.5절). 옛 리뷰 집계 티켓 항목이거나 객체가 아니면(null 은 둠) 새 절, 아니면 started → id → spent 차례로 고친다.
fn convert_budget<E>(records: &mut Vec<(String, JValue)>, new_id: &mut dyn FnMut() -> Result<String, E>, notes: &mut RoundNotes) -> Result<(), E> {
    let Some(raw) = records.iter().find(|(key, _)| key == SESSION_BUDGET_SECTION_KEY).map(|(_, value)| value.clone()) else { return Ok(()) };
    let all = recorded_round_outcomes(records, None);
    if session_budget_frame_corruption(Some(&raw)).is_some() {
        let section = JValue::Obj(vec![("id".into(), JValue::Str(new_id()?)), ("started".into(), JValue::Null), ("spent".into(), JValue::Int(all as i128))]);
        put_key(records, SESSION_BUDGET_SECTION_KEY, section);
        notes.budget.push(BUDGET_REPLACED.to_string());
        return Ok(());
    }
    let JValue::Obj(mut section) = raw else { return Ok(()) };
    match section.iter().find(|(key, _)| key == "started").map(|(_, value)| value) {
        None | Some(JValue::Null) => {}
        Some(JValue::Str(text)) if !text.is_empty() => {}
        Some(_) => {
            put_key(&mut section, "started", JValue::Null);
            notes.budget.push("started".into());
        }
    }
    if !matches!(section.iter().find(|(key, _)| key == "id").map(|(_, value)| value), Some(JValue::Str(id)) if !id.is_empty()) {
        put_key(&mut section, "id", JValue::Str(new_id()?));
        notes.budget.push("id".into());
    }
    if section.iter().find(|(key, _)| key == "spent").is_some_and(|(_, spent)| session_budget_spent_corruption(spent).is_some()) {
        let started = section.iter().find(|(key, _)| key == "started").and_then(|(_, value)| value.as_str()).map(str::to_string);
        let spent = recorded_round_outcomes(records, started.as_deref());
        put_key(&mut section, "spent", JValue::Int(spent as i128));
        notes.budget.push("spent".into());
    }
    put_key(records, SESSION_BUDGET_SECTION_KEY, JValue::Obj(section));
    Ok(())
}

/// 지금 자리 리뷰 라운드 기록의 옛 꼴을 바꾼다(B29 `acked_through` 지움, B30 `number` 만 있는 행에 `sequence`, B31 count·예산 절). `at` 은
/// 다리 시각, `new_id` 는 새 uuid4 16진. 최상위가 객체가 아니면 두어 읽는 쪽의 엔진 오류로 남긴다.
pub fn convert_round_records<E>(records: &mut JValue, at: &str, new_id: &mut dyn FnMut() -> Result<String, E>) -> Result<RoundNotes, E> {
    let mut notes = RoundNotes::default();
    let JValue::Obj(pairs) = records else { return Ok(notes) };
    for (name, entry) in pairs.iter_mut() {
        if name != SESSION_BUDGET_SECTION_KEY {
            convert_entry(name, entry, at, new_id, &mut notes)?;
        }
    }
    convert_budget(pairs, new_id, &mut notes)?;
    Ok(notes)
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
            assert_eq!(line(&text), ("pm board list --status open".to_string(), false), "{text}");
        }
        assert_eq!(line("Python backbone은 `python3 .project_manager/tools/pm_bootstrap.py`다."), ("Python backbone은 `pm bootstrap`다.".to_string(), false));
        assert_eq!(line("  python3 .project_manager/tools/contradiction_lint.py x"), ("  pm adr contradiction-lint x".to_string(), false));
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
            "python3 .project_manager/tools/pm_config.py manager",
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
        assert_eq!(line("python3 .project_manager/tools/pm_config.py update --from x"), ("pm config update --from x".to_string(), false));
        assert_eq!(line("python3 .project_manager/tools/pm_update.py --from <upstream> --dry-run"), ("pm update --from <upstream> --dry-run".to_string(), false));
        // 명령 범위는 주석·셸 구분 앞까지다.
        assert_eq!(line("python3 .project_manager/tools/pm_log.py tail  # migrate 는 없다"), ("pm log tail  # migrate 는 없다".to_string(), false));
    }

    /// `exact` 넷은 JSON 글 토큰을 따옴표째 바꾸고 표지가 남지 않는다.
    #[test]
    fn exact_tokens() {
        let hook = |name: &str| format!(r#""pm --home \"${{CLAUDE_PROJECT_DIR}}\" hook claude {name}""#);
        for (old, name) in [
            (r#""${CLAUDE_PROJECT_DIR}/.claude/ctx_stop_hook.sh --git-anchor-hook""#, "git-check"),
            (r#""${CLAUDE_PROJECT_DIR}/.claude/ctx_stop_hook.sh""#, "ctx"),
            (r#""${CLAUDE_PROJECT_DIR}/.claude/delegate_channel_guard_hook.sh""#, "delegate-channel"),
        ] {
            assert_eq!(line(&format!(r#"            "command": {old},"#)), (format!(r#"            "command": {},"#, hook(name)), false));
        }
        assert_eq!(line(r#"    "command": ".claude/ctx_statusline.sh","#), (r#"    "command": "pm hook claude statusline","#.to_string(), false));
        // exact 가 아닌 같은 낱말(인용 밖)은 표지로 남는다.
        assert_eq!(line("ctx_stop_hook.sh 를 부른다"), ("ctx_stop_hook.sh 를 부른다".to_string(), true));
    }

    /// 도구 열다섯 각각 경로 꼴과 맨 이름 꼴이 같은 `pm <새> x` 줄이 되고, 대응표 글(역사선은 `/` 로 읽음)에 홈 실행 파일 자리가 없다.
    #[test]
    fn path_and_bare_forms_meet_and_map_has_no_home_binary() {
        let map = command_map();
        assert_eq!(map.tools.len(), 15);
        for (tool, new) in &map.tools {
            let expected = (format!("pm {new} x"), false);
            assert_eq!(line(&format!("python3 .project_manager/tools/{tool}.py x")), expected, "{tool} 경로 꼴");
            assert_eq!(line(&format!("{tool}.py x")), expected, "{tool} 맨 이름 꼴");
        }
        assert!(!COMMAND_MAP_TEXT.replace('\\', "/").contains(".project_manager/bin"));
    }

    /// 사용자 줄은 그대로이고 알리지 않는다.
    #[test]
    fn user_lines_untouched() {
        for text in ["python3 manage.py runserver", "my-board.py x", "python3 -m pytest tests/ -q", "board.pyc x", "`pm board list`"] {
            assert_eq!(line(text), (text.to_string(), false), "{text}");
        }
    }

    /// 줄 끝 보존(LF·CRLF·끝 줄 끝 없음)과 두 번 적용, 알림 줄 번호.
    #[test]
    fn text_keeps_line_endings_and_is_idempotent() {
        let text = "a\r\npython3 .project_manager/tools/board.py list\r\nPYTHONUTF8=1 x\nboard.py show T-1";
        let once = rewrite_text(text);
        assert_eq!(once.text, "a\r\npm board list\r\nPYTHONUTF8=1 x\npm board show T-1");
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
        assert_eq!(line("Bash(python3 .project_manager/tools/board.py *)"), ("Bash(pm board *)".to_string(), false));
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
        assert_eq!((map.tools.len(), map.gone_tools.len(), map.gone_subs.len(), map.gone_args.len(), map.exact.len(), map.marks.len()), (15, 3, 3, 19, 4, 14));
        let names: BTreeSet<&str> = map.tools.iter().map(|(old, _)| old.as_str()).chain(map.gone_tools.iter().map(String::as_str)).collect();
        assert_eq!(names.len(), 18);
        assert!(map.gone_subs.iter().map(|(tool, _)| tool).chain(map.gone_args.iter().map(|(tool, _, _)| tool)).all(|tool| names.contains(tool.as_str())));
        assert!(parse_command_map("tool\tx").unwrap_err().starts_with("1째 줄"));
        assert!(parse_command_map("odd\tx\ty").is_err());
    }

    /// v1.11.0 표 — 행 수(copied 117, rendered 20, template 9), 경로 겹침 없음, 그리는 문서 넷 × 다섯 묶음, 묶음 고르기, 머리의 판.
    #[test]
    fn v111_table_parses() {
        let table = parse_v111_table(V111_TABLE_TEXT).unwrap();
        assert_eq!((table.copied.len(), table.rendered.len(), table.templates.len()), (117, 20, 9));
        let copied: BTreeSet<&str> = table.copied.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(copied.len(), table.copied.len());
        let documents: BTreeSet<&str> = table.rendered.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(documents.len(), 4);
        assert!(documents.iter().all(|path| !copied.contains(path)));
        let role = ".project_manager/wiki/pm_role.md";
        let base = |harnesses: &[&str]| table.engine_bases(harnesses).into_iter().find(|(path, _)| *path == role).unwrap().1.to_string();
        assert_eq!(base(&["claude"]), base(&["claude", "opencode"]));
        assert_ne!(base(&["claude", "opencode", "codex"]), base(&["claude"]));
        assert_eq!(base(&["codex", "claude", "opencode"]), base(&["claude", "opencode", "codex"]));
        assert!(table.engine_bases(&["codex"]).iter().all(|(path, _)| !path.starts_with(".claude/")));
        assert!(table.template_sha256("templates/claude_code/CLAUDE.lite.md").is_some());
        assert!(parse_v111_table("copied\t*\tx\tnothex").is_err());
        let head: Vec<&str> = V111_TABLE_TEXT.lines().take_while(|line| line.starts_with('#')).collect();
        assert_eq!(head.len(), 3);
        assert!(head[0].starts_with(&format!("# {V111_TABLE_VERSION} 출하본")) && !V111_TABLE_TEXT.contains("v1.10.0"), "{head:?}");
    }

    /// 판 읽기와 v1.11 판 꼴.
    #[test]
    fn engine_rev() {
        assert_eq!(v1_engine_rev("\"\"\"doc\"\"\"\nENGINE_REV = \"v1.11.0\"\r\nX = 1\n"), Some("v1.11.0"));
        assert_eq!(v1_engine_rev("X = 1\n"), None);
        assert!(is_v111("v1.11.0") && is_v111("v1.11.12"));
        for rev in ["v1.10.0", "v1.10.3", "v1.110.0", "v1.11.", "v1.11.0-rc1", "v1.9.3", "v2.0.0"] {
            assert!(!is_v111(rev), "{rev}");
        }
    }

    /// R1 글 — 판 있음·판 모름 바이트, 명령 부분의 저장소는 받는 곳 기본값의 저장소다.
    #[test]
    fn v1_stop_guide_bytes() {
        let tail = "1.x 홈은 pm 1.11.0 을 거쳐 넘어간다. 이 홈 뿌리에서 차례로 실행한다: 1) git clone -q --single-branch -b v1.11.0 https://github.com/sumin-ahn/project_manager.git .project_manager/.local/pm-v1.11.0 2) ./pm-update.sh --from .project_manager/.local/pm-v1.11.0 (Windows PowerShell 은 ./pm-update.cmd)";
        assert_eq!(v1_stop_tail(), tail);
        assert_eq!(v1_stop_guide(Some("v1.10.0")), format!("[중단] 이 홈의 v1 엔진은 v1.10.0 이다(다리는 v1.11.x 만 받는다). {tail}"));
        assert_eq!(v1_stop_guide(None), format!("[중단] 이 홈의 v1 엔진은 판 모름 이다(다리는 v1.11.x 만 받는다). {tail}"));
        let repository = format!("{}.git", crate::release_rules::DEFAULT_RELEASE_BASE.strip_suffix("/releases").unwrap());
        assert_eq!(V1_REPOSITORY, repository);
    }

    /// 1.11 넘어가기가 남기는 이름 셋만 고른다(이름이 비슷한 것은 아니다).
    #[test]
    fn handover_leftover_names() {
        for name in ["pm-v1.11.0", "pm-v2-abc123", "pm-v2-run", "v1-dirty.json"] {
            assert!(is_handover_leftover(name), "{name}");
        }
        for name in ["pm-v1.11.1", "xpm-v2-a", "pm-v2", "v1-dirty.json.bak", "upstream-cache", "update.lock"] {
            assert!(!is_handover_leftover(name), "{name}");
        }
    }

    /// 목록 파일 — 빈 배열·경로 둘·다른 키는 받고, JSON 아님·꼭대기 배열·`dirty` 없음·배열 아님·문자열 아닌 원소는 거절한다.
    #[test]
    fn v1_dirty_list() {
        assert_eq!(parse_v1_dirty(r#"{"dirty": []}"#), Ok(Vec::new()));
        assert_eq!(parse_v1_dirty(r#"{"dirty": ["CLAUDE.md", ".project_manager/tools/x.py"]}"#), Ok(vec!["CLAUDE.md".to_string(), ".project_manager/tools/x.py".to_string()]));
        assert_eq!(parse_v1_dirty(r#"{"dirty": ["a"], "made_by": "1.11"}"#), Ok(vec!["a".to_string()]));
        for bad in ["{broken", r#"["a"]"#, r#"{"other": []}"#, r#"{"dirty": "a"}"#, r#"{"dirty": [1]}"#, r#"{"dirty": null}"#] {
            assert!(parse_v1_dirty(bad).is_err(), "{bad}");
        }
    }

    /// R2 — 목록이 있으면 목록 경로만 본다(목록 밖 상태 경로는 무시, tools 경로와 다리 대상은 막음, 대상 아닌 경로는 통과). 없으면 git 상태
    /// (tools 추적 파일 수정은 통과, tools 추적 안 된 파일은 막음, manifest 처럼 대상인 tools 밖 경로는 막음).
    #[test]
    fn dirty_blocked_rules() {
        let set = |items: &[&str]| items.iter().map(|item| item.to_string()).collect::<BTreeSet<String>>();
        let targets = set(&["CLAUDE.md", ".project_manager/engine.manifest", ".claude/settings.json"]);
        let listed = vec!["notes.md".to_string(), "CLAUDE.md".to_string(), ".project_manager/tools/mine.py".to_string()];
        assert_eq!(dirty_blocked(DirtySource::Listed(&listed), &targets), [".project_manager/tools/mine.py", "CLAUDE.md"]);
        assert_eq!(dirty_blocked(DirtySource::Listed(&[]), &targets), Vec::<String>::new());
        let dirty = set(&[".project_manager/tools/board.py", ".project_manager/tools/mine.py", ".project_manager/engine.manifest", "notes.md"]);
        let tracked = set(&[".project_manager/tools/board.py", ".project_manager/engine.manifest"]);
        assert_eq!(
            dirty_blocked(DirtySource::Status { dirty: &dirty, tracked: &tracked }, &targets),
            [".project_manager/engine.manifest", ".project_manager/tools/mine.py"]
        );
    }

    /// 채움 본문 — 4,129바이트 ASCII, CRLF 2,050개이고 홀로 선 LF 없음, 첫 줄과 끝 줄. LF 로 바꾼 본문도 채움이고, 빈 줄 하나 더한 본문과
    /// v1 진입 스크립트 본문은 채움이 아니다.
    #[test]
    fn entry_stub_body() {
        let stub = entry_stub_bytes();
        assert_eq!(stub.len(), 4129);
        assert!(stub.is_ascii());
        let text = std::str::from_utf8(&stub).unwrap();
        assert_eq!((text.matches("\r\n").count(), text.matches('\n').count()), (2050, 2050));
        assert!(text.starts_with("@echo off\r\n\r\n") && text.ends_with("\r\nexit /b %ERRORLEVEL%\r\n"));
        assert!(is_entry_stub(&stub));
        assert!(is_entry_stub(text.replace("\r\n", "\n").as_bytes()));
        assert!(!is_entry_stub(format!("\r\n{text}").as_bytes()));
        assert!(!is_entry_stub(b"@echo off\r\npy -3 .project_manager\\tools\\pm_update.py %*\r\n"));
        assert_eq!(ENTRY_STUB_SCRIPTS, ["pm-config.cmd", "pm-update.cmd"]);
    }

    /// B15: 옛 log 원문은 머리 뒤에 바이트 그대로(CRLF, 끝 줄바꿈 없음) 붙고, current 머리는 내장 씨앗의 첫 항목 줄 앞이다.
    #[test]
    fn legacy_log_archive_and_seed_header() {
        let old = "# Log\r\n\r\n## [2026-01-01] create | x\r\n- 끝 줄바꿈 없음";
        let archive = legacy_log_archive(old);
        assert!(archive.starts_with("# Log archive 0000 (legacy — 마이그레이션 이전 단일 log.md)\n\n> 구조 전환 전의 기존 `log.md` 를 그대로 옮겨 확정."));
        assert_eq!(&archive[LEGACY_LOG_ARCHIVE_HEAD.len()..], old);
        assert!(LEGACY_LOG_ARCHIVE_HEAD.ends_with("`log/current.md`.\n\n"));
        let seed = include_str!("../../../templates/claude_code/.project_manager/wiki/log/current.md");
        let header = current_log_header(seed);
        assert!(header.starts_with("# Project Log\n") && header.ends_with("\n\n") && !header.lines().any(|line| line.starts_with("## [")), "{header:?}");
        assert!(seed[header.len()..].starts_with("## [{{DATE}}] create"));
        assert_eq!(current_log_header("# 머리만\n"), "# 머리만\n");
    }

    /// 구표기 키 판정(다리만 쓴다)과 v1 클론 판정.
    #[test]
    fn legacy_keys_and_v1_mark() {
        assert!(is_legacy_key("ctx_window_tokens_claude") && !is_legacy_key("ctx_window_tokens_") && is_legacy_key("upstream_rev"));
        assert!(!is_legacy_key("identity.user") && !is_legacy_key("runtime.py"));
        assert_eq!(legacy_replacement("user").as_deref(), Some("identity.user"));
        assert_eq!(legacy_replacement("ctx_window_tokens_ codex ").as_deref(), Some("harness.codex.ctx_window_tokens"));
        assert_eq!(legacy_replacement("session"), None);
        assert_eq!(LEGACY_KEY_MAP.len(), 48);
        assert!(v1_marked(&pairs(&[("a", "1"), ("upstream.seen_rev", "x")])));
        assert!(!v1_marked(&pairs(&[("user", "me"), ("upstream.path", "/x")])));
    }

    /// B27 묶음 값과 B32 줄 판정 — 겹침 129 줄과 짝 없는 대리 코드는 Rust 만 못 읽고, 깨진 JSON 은 두 판 모두 건너뛴다.
    #[test]
    fn old_row_cluster_and_unreadable_lines() {
        assert_eq!(old_row_cluster("T-0778"), "C-T-0778");
        let deep = format!("{}{}", "[".repeat(129), "]".repeat(129));
        assert!(rust_unreadable_json_line(&deep));
        assert!(rust_unreadable_json_line(r#"{"x": "\ud800"}"#));
        assert!(!rust_unreadable_json_line("{broken"));
        assert!(!rust_unreadable_json_line(r#"{"event": "x"}"#));
        assert!(!rust_unreadable_json_line(""));
    }

    fn ids() -> impl FnMut() -> Result<String, ()> {
        let mut next = 0;
        move || {
            next += 1;
            Ok(format!("id{next}"))
        }
    }

    fn convert(text: &str) -> (JValue, RoundNotes) {
        let mut records = loads(text).unwrap();
        let notes = convert_round_records(&mut records, "2026-12-21T00:00:00+00:00", &mut ids()).unwrap();
        (records, notes)
    }

    fn one(value: &JValue) -> String {
        pm_pycompat::pyjson::dumps(value, pm_pycompat::pyjson::JsonLayout::OneLine)
    }

    /// B29~B31 리뷰 집계 티켓 항목: acked_through 지움, number 만 있는 행에 sequence, count > 예약 행이면 판정 행을 순번 최댓값 뒤로 앞에
    /// 채움, count < 예약 행이면 count 를 행 수로. 두 번째 적용은 바꾸지 않는다.
    #[test]
    fn round_entries_convert_and_second_run_is_quiet() {
        let text = r#"{"T-1": {"acked_through": 2, "count": 4, "sequence": 3, "records": [{"id": "a", "number": 5}, {"id": "b", "number": 2, "sequence": 2}]},
                       "T-2": {"count": 1, "records": [{"id": "c", "sequence": 1}, {"id": "d", "sequence": 2}]}, "T-3": {"count": 1, "records": [{"id": "e", "sequence": 1}]}}"#;
        let (records, notes) = convert(text);
        assert_eq!((notes.acked, notes.numbered, notes.filled), (1, 1, 2));
        assert_eq!(notes.counts, vec![("T-1".to_string(), 4, 4), ("T-2".to_string(), 1, 2)]);
        assert!(notes.budget.is_empty());
        let first = records.get("T-1").unwrap();
        assert!(first.get("acked_through").is_none());
        assert_eq!(first.get("sequence"), Some(&JValue::Int(7)));
        let JValue::Arr(rows) = first.get("records").unwrap() else { panic!() };
        assert_eq!(one(&rows[0]), r#"{"id": "id1", "number": 6, "sequence": 6, "started_at": "2026-12-21T00:00:00+00:00", "target_rev": null, "deadline": null, "finished_at": "2026-12-21T00:00:00+00:00", "verdict": true}"#);
        assert_eq!((rows[1].get("sequence"), rows[1].get("verdict")), (Some(&JValue::Int(7)), Some(&JValue::Bool(true))));
        assert_eq!(one(&rows[2]), r#"{"id": "a", "number": 5, "sequence": 5}"#);
        assert_eq!(records.get("T-2").unwrap().get("count"), Some(&JValue::Int(2)));
        let (again, quiet) = convert(&one(&records));
        assert_eq!((one(&again), quiet.changed()), (one(&records), false));
    }

    /// 객체가 아닌 항목·행, 수가 아닌 count, i64 밖 count, 최상위가 객체가 아닌 기록은 패닉 없이 둔다(I5).
    #[test]
    fn damaged_round_records_are_left_alone() {
        for text in [r#"[1]"#, r#"{"T-1": 3}"#, r#"{"T-1": {"count": "2", "records": []}}"#, r#"{"T-1": {"count": "2"}}"#,
                     r#"{"T-1": {"count": 2.5, "records": [1, null]}}"#, r#"{"T-1": {"count": 99999999999999999999999, "records": []}}"#,
                     r#"{"T-1": {"count": 1, "records": [1, "x"]}}"#] {
            let (records, notes) = convert(text);
            assert_eq!((one(&records), notes.changed()), (one(&loads(text).unwrap()), false), "{text}");
        }
    }

    /// 큰 count 도 상한 없이 모자란 행을 모두 채운다(F-001). 순번은 1 부터 count 까지, 두 번째 적용은 바꾸지 않는다.
    #[test]
    fn large_count_fills_every_missing_row() {
        let (records, notes) = convert(r#"{"T-1": {"count": 10001, "records": []}}"#);
        assert_eq!((notes.filled, notes.counts.clone()), (10001, vec![("T-1".to_string(), 10001, 10001)]));
        let entry = records.get("T-1").unwrap();
        let JValue::Arr(rows) = entry.get("records").unwrap() else { panic!() };
        assert_eq!(rows.len(), 10001);
        assert_eq!((rows[0].get("sequence"), rows[10000].get("sequence")), (Some(&JValue::Int(1)), Some(&JValue::Int(10001))));
        assert_eq!(entry.get("sequence"), Some(&JValue::Int(10001)));
        let (_, quiet) = convert(&one(&records));
        assert!(!quiet.changed());
    }

    /// 채울 행 번호가 i128 을 넘는 항목(sequence 가 상한 근처)은 panic 하지 않고 그대로 둔다(count 가 i64 밖인 항목과 같은 처리, I5).
    #[test]
    fn sequence_near_the_top_is_left_alone() {
        let text = r#"{"T-1": {"count": 2, "records": [{"sequence": 170141183460469231731687303715884105727}]}}"#;
        let (records, notes) = convert(text);
        assert_eq!(notes.filled, 0);
        let JValue::Arr(rows) = records.get("T-1").unwrap().get("records").unwrap() else { panic!() };
        assert_eq!(rows.len(), 1);
    }

    /// 예약 행 이전 꼴 `{acked_through, count}`(records 칸 없음) — count 만큼 판정 행을 채워 records 칸을 만든다. count 0 이고 칸이 없는 항목은
    /// 그대로다(F-002).
    #[test]
    fn entry_without_records_gets_filled_rows() {
        let text = r#"{"T-0456": {"acked_through": 1, "count": 3}, "T-0457": {"count": 0}}"#;
        let (records, notes) = convert(text);
        assert_eq!((notes.acked, notes.filled, notes.counts.clone()), (1, 3, vec![("T-0456".to_string(), 3, 3)]));
        let entry = records.get("T-0456").unwrap();
        let JValue::Arr(rows) = entry.get("records").unwrap() else { panic!() };
        let sequences: Vec<_> = rows.iter().map(|row| row.get("sequence").cloned()).collect();
        assert_eq!(sequences, [1, 2, 3].map(|number| Some(JValue::Int(number))));
        assert!(rows.iter().all(|row| row.get("verdict") == Some(&JValue::Bool(true))));
        assert_eq!(entry.get("sequence"), Some(&JValue::Int(3)));
        assert_eq!(one(records.get("T-0457").unwrap()), r#"{"count": 0}"#);
        let (_, quiet) = convert(&one(&records));
        assert!(!quiet.changed());
    }

    /// records 칸의 꼴 다섯(없음, null, 객체, 글, 배열)과 수 — 배열이 아니면 예약 행 0개로 보아 count 만큼 채운 배열로 바꾸고, count 0 이면 칸을
    /// 그대로 둔다. 음수 count 는 예약 행 수(0)로 맞추고 칸은 그대로다.
    #[test]
    fn records_slot_kinds_follow_the_count_rule() {
        for slot in ["null", "{}", r#""x""#, "5", "[]"] {
            let (records, notes) = convert(&format!(r#"{{"T-1": {{"count": 2, "records": {slot}}}}}"#));
            assert_eq!((notes.filled, notes.counts.clone()), (2, vec![("T-1".to_string(), 2, 2)]), "{slot}");
            let JValue::Arr(rows) = records.get("T-1").unwrap().get("records").unwrap() else { panic!("{slot}") };
            assert_eq!(rows.len(), 2, "{slot}");
            let quiet = format!(r#"{{"T-1": {{"count": 0, "records": {slot}}}}}"#);
            let (same, notes) = convert(&quiet);
            assert_eq!((one(&same), notes.changed()), (one(&loads(&quiet).unwrap()), false), "{slot}");
        }
        let (records, notes) = convert(r#"{"T-1": {"count": -1, "records": "x"}}"#);
        assert_eq!((one(&records), notes.counts), (r#"{"T-1": {"count": 0, "records": "x"}}"#.to_string(), vec![("T-1".to_string(), -1, 0)]));
    }

    /// 예산 절(T-1134 6.5절 여섯 갈래): 옛 항목·객체 아님은 새 절(모든 산출 수), started 손상은 null, id 없음·빈 글·글 아님은 새 id, spent 손상은
    /// started 뒤 산출 수(없으면 모든 산출 수). null 절과 정상 절은 둔다.
    #[test]
    fn budget_section_six_branches() {
        let rounds = r#""T-1": {"count": 0, "records": [], "rounds": [{"ts": "2026-01-01T00:00:00+00:00"}, {"ts": "2026-03-01T00:00:00+00:00"}, 5]}"#;
        let budget = |wave: &str| {
            let (records, notes) = convert(&format!("{{{rounds}, \"wave\": {wave}}}"));
            (one(records.get("wave").unwrap()), notes.budget)
        };
        assert_eq!(budget(r#"{"count": 1}"#), (r#"{"id": "id1", "started": null, "spent": 2}"#.to_string(), vec![BUDGET_REPLACED.to_string()]));
        assert_eq!(budget("[1]"), (r#"{"id": "id1", "started": null, "spent": 2}"#.to_string(), vec![BUDGET_REPLACED.to_string()]));
        assert_eq!(budget(r#"{"id": "g", "started": 5, "spent": 1}"#), (r#"{"id": "g", "started": null, "spent": 1}"#.to_string(), vec!["started".to_string()]));
        assert_eq!(budget(r#"{"id": "", "started": null, "spent": 1}"#), (r#"{"id": "id1", "started": null, "spent": 1}"#.to_string(), vec!["id".to_string()]));
        assert_eq!(budget(r#"{"started": null, "spent": 1}"#), (r#"{"started": null, "spent": 1, "id": "id1"}"#.to_string(), vec!["id".to_string()]));
        assert_eq!(budget(r#"{"id": "g", "started": "2026-02-01T00:00:00+00:00", "spent": -3}"#),
            (r#"{"id": "g", "started": "2026-02-01T00:00:00+00:00", "spent": 1}"#.to_string(), vec!["spent".to_string()]));
        assert_eq!(budget(r#"{"id": "g", "started": "", "spent": "x"}"#), (r#"{"id": "g", "started": null, "spent": 2}"#.to_string(), vec!["started".to_string(), "spent".to_string()]));
        assert_eq!(budget("null"), ("null".to_string(), Vec::<String>::new()));
        assert_eq!(budget(r#"{"id": "g", "started": null, "spent": 0}"#), (r#"{"id": "g", "started": null, "spent": 0}"#.to_string(), Vec::<String>::new()));
    }

    /// B28 합치기: 지금 기록에 없는 키만 옮기고 예산 절은 옮기지 않는다. 옛 기록이 객체가 아니면 글.
    #[test]
    fn merge_moves_only_missing_review_tickets() {
        let mut current = loads(r#"{"T-1": {"count": 9}}"#).unwrap();
        let old = loads(r#"{"T-1": {"count": 1}, "T-2": {"count": 2}, "wave": {"id": "x"}}"#).unwrap();
        assert_eq!(merge_old_round_records(&mut current, &old).unwrap(), (vec!["T-2".to_string()], vec!["T-1".to_string()]));
        assert_eq!(one(&current), r#"{"T-1": {"count": 9}, "T-2": {"count": 2}}"#);
        assert_eq!(merge_old_round_records(&mut current, &loads("[]").unwrap()).unwrap_err(), "최상위가 list 다");
    }
}
