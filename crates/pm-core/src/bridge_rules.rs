//! v1.11.x 홈을 v2 로 올리는 다리(R9-02·R9-03, N4)의 순수 규칙 — 판 읽기, 명령 줄 바꾸기(U2 C), local.conf 옮김·지움(v1.10 구표기 키 표는
//! 여기에만 있다. 1.11 의 기록 꼴은 1.10 과 같다), v1.11.0 출하본 sha256 표, 옛 log 나누기, 1.11 이 아닌 v1 홈의 멈춤 글, 1.11 넘어가기가 넘기는 변경 목록과 남기는 자리, Windows 진입 스크립트의 채움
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
use crate::ask_rules::parse_ask;
use crate::harness_ctx_rules::parse_settings;
use crate::jsonc_edit::set_literal;
use crate::principle_rules::{parse_registry, RecallOn, RuleLayer};
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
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
/// 대응표에서 대신 쓸 것이 없다는 칸.
const NOTHING_INSTEAD: &str = "-";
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
pub(crate) const WORD_BREAK: [char; 6] = [' ', '\t', '`', '\'', '"', '('];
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
/// 1.11 의 갱신이 바꾼 파일을 다음 실행까지 남기는 기록의 이름(`.project_manager/.local` 아래). 이전이 끝나면 지운다.
pub const V1_UPDATED_NAME: &str = "v1-updated.json";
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

/// 1.11 넘어가기와 이전이 `.project_manager/.local` 바로 아래에 남기는 항목인가(받은 1.11 폴더, 받은 pm 임시 폴더, 목록 파일, 갱신이 바꾼 파일의 기록).
pub fn is_handover_leftover(name: &str) -> bool {
    name == V111_CHECKOUT_DIR || name.starts_with(V2_STAGING_PREFIX) || name == V1_DIRTY_LIST_NAME || name == V1_UPDATED_NAME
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
    /// (없어진 도구, 대신 쓸 것)
    pub gone_tools: Vec<(String, Option<String>)>,
    /// (도구, 없어진 하위 명령)
    pub gone_subs: Vec<(String, String)>,
    /// (도구, 하위 명령(있으면 그 하위 명령일 때만), 없어진 옵션)
    pub gone_args: Vec<(String, Option<String>, String)>,
    /// (옛 토큰, 새 토큰) — 긴 옛 토큰 먼저.
    pub exact: Vec<(String, String)>,
    /// (알릴 낱말, 대신 쓸 것). 긴 낱말 먼저.
    pub marks: Vec<(String, Option<String>)>,
    /// (없어진 스킬 이름, 대신 부를 명령)
    pub skills: Vec<(String, String)>,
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
        let instead = || (new != NOTHING_INSTEAD).then(|| new.to_string());
        match kind {
            "tool" => map.tools.push((old.to_string(), new.to_string())),
            "gone-tool" => map.gone_tools.push((old.to_string(), instead())),
            "gone-sub" => map.gone_subs.push((old.to_string(), new.to_string())),
            "gone-arg" => {
                let (tool, sub) = match old.split_once(' ') {
                    Some((tool, sub)) => (tool.to_string(), Some(sub.to_string())),
                    None => (old.to_string(), None),
                };
                map.gone_args.push((tool, sub, new.to_string()));
            }
            "exact" => map.exact.push((old.to_string(), new.to_string())),
            "mark" => map.marks.push((old.to_string(), instead())),
            "skill" => map.skills.push((old.to_string(), new.to_string())),
            other => return Err(format!("{}째 줄: 모르는 종류 '{other}'", index + 1)),
        }
    }
    map.exact.sort_by(|left, right| right.0.len().cmp(&left.0.len()));
    map.marks.sort_by(|left, right| right.0.len().cmp(&left.0.len()));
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
        self.gone_tools.iter().any(|(gone, _)| gone == tool) || self.gone_word(tool, words).is_some()
    }

    /// 없어진 하위 명령이나 옵션과, 그것 없이 쓸 수 있는 명령(하위 명령이 없어졌으면 None).
    fn gone_word(&self, tool: &str, words: &[&str]) -> Option<(&str, Option<String>)> {
        let first = words.iter().find(|word| !word.starts_with('-')).copied();
        if let Some((_, sub)) = self.gone_subs.iter().find(|(gone_tool, sub)| gone_tool == tool && Some(sub.as_str()) == first) {
            return Some((sub, None));
        }
        let (_, sub, option) = self.gone_args.iter().find(|(gone_tool, sub, option)| {
            gone_tool == tool
                && sub.as_deref().is_none_or(|sub| Some(sub) == first)
                && words.iter().any(|word| word.split('=').next() == Some(option.as_str()))
        })?;
        let sub = sub.as_deref().map(|sub| format!(" {sub}")).unwrap_or_default();
        Some((option, self.new_words(tool).map(|new| format!("{BARE_PM} {new}{sub}"))))
    }

    /// `<도구>.py` 하나가 말할 낱말과 대신 쓸 것. `rest` 는 그 뒤의 글이다. 대응표에 없는 도구면 None.
    fn tool_fix(&self, tool: &str, rest: &str) -> Option<(String, Option<String>)> {
        if let Some((_, instead)) = self.gone_tools.iter().find(|(gone, _)| gone == tool) {
            return Some((format!("{tool}{PY_SUFFIX}"), instead.clone()));
        }
        let new = self.new_words(tool)?;
        Some(match self.gone_word(tool, &command_words(rest)) {
            Some((gone, instead)) => (format!("{tool}{PY_SUFFIX} {gone}"), instead),
            None => (format!("{tool}{PY_SUFFIX}"), Some(format!("{BARE_PM} {new}"))),
        })
    }
}

/// 손으로 고칠 낱말 하나. `instead` 가 없으면 그 줄을 뺀다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandFix {
    pub word: String,
    pub instead: Option<String>,
    /// 1부터.
    pub lines: Vec<usize>,
}

/// 옮긴 글에 남은 손으로 고칠 낱말. `removed` 는 이전이 지운 파일의 홈 경로다. 한 자리는 한 번만 말한다(지운 파일의 경로, 도구 이름, 표의 낱말, 스킬 차례).
pub fn hand_fixes(text: &str, removed: &[String]) -> Vec<HandFix> {
    let mut fixes: Vec<HandFix> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        for (word, instead) in line_fixes(line, removed) {
            match fixes.iter_mut().find(|fix| fix.word == word && fix.instead == instead) {
                Some(fix) if fix.lines.last() == Some(&(index + 1)) => {}
                Some(fix) => fix.lines.push(index + 1),
                None => fixes.push(HandFix { word, instead, lines: vec![index + 1] }),
            }
        }
    }
    fixes
}

fn line_fixes(line: &str, removed: &[String]) -> Vec<(String, Option<String>)> {
    let map = command_map();
    let (mut rest, mut found) = (line.replace('\\', "/"), Vec::new());
    for path in removed {
        if !names_word(&rest, path) {
            continue;
        }
        // 경로에 든 이름이 대신 쓸 것을 정한다.
        let instead = map.marks.iter().find(|(mark, instead)| instead.is_some() && path.contains(mark.as_str())).and_then(|(_, instead)| instead.clone());
        let instead = instead.or_else(|| map.skills.iter().find(|(name, _)| names_word(path, name)).map(|(_, new)| new.clone()));
        found.push((path.clone(), instead));
        rest = rest.replace(path.as_str(), &blank(path));
    }
    let mut search = 0;
    while let Some(at) = rest[search..].find(PY_SUFFIX).map(|at| search + at) {
        search = at + PY_SUFFIX.len();
        let start = rest[..at].char_indices().rev().find(|(_, c)| !is_name_char(*c)).map_or(0, |(index, c)| index + c.len_utf8());
        let part_of_name = rest[..start].ends_with('-') || rest[search..].chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_');
        let Some(fix) = map.tool_fix(&rest[start..at], &rest[search..]).filter(|_| !part_of_name) else { continue };
        found.push(fix);
        let start = if rest[..start].ends_with(TOOLS_PATH_HEAD) { start - TOOLS_PATH_HEAD.len() } else { start };
        rest.replace_range(start..search, &blank(&rest[start..search]));
    }
    for (mark, instead) in &map.marks {
        if rest.contains(mark.as_str()) {
            found.push((mark.clone(), instead.clone()));
            rest = rest.replace(mark.as_str(), &blank(mark));
        }
    }
    found.extend(map.skills.iter().filter(|(name, _)| names_word(&rest, name)).map(|(name, new)| (name.clone(), Some(new.clone()))));
    found
}

/// 이미 말한 글의 자리. 자리의 수가 같아 뒤의 글이 밀리지 않는다.
fn blank(text: &str) -> String {
    " ".repeat(text.len())
}

/// `text` 에 `name` 이 온 낱말로 있는가. `pm-update.sh` 처럼 다른 이름의 일부는 아니다.
fn names_word(text: &str, name: &str) -> bool {
    let part = |c: char| is_name_char(c) || c == '-';
    text.match_indices(name).any(|(at, _)| {
        let mut after = text[at + name.len()..].chars();
        let next = after.next();
        !text[..at].chars().next_back().is_some_and(part) && !next.is_some_and(part) && !(next == Some('.') && after.next().is_some_and(is_name_char))
    })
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
pub(crate) fn is_interpreter_word(word: &str) -> bool {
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

/// 줄 끝 없는 한 줄을 바꾼다.
pub fn rewrite_line(line: &str) -> String {
    let map = command_map();
    let mut text = line.to_string();
    for (old, new) in &map.exact {
        text = text.replace(old.as_str(), new);
    }
    rewrite_bare_form(map, &rewrite_path_form(map, &text))
}

/// 글 전체를 줄마다 바꾼 글과 바꾼 줄 수(`\n`·`\r\n`·끝 줄 끝 없음을 그대로 둔다). 바꾸지 못한 것은 [`hand_fixes`] 가 말한다.
pub fn rewrite_text(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut changed = 0;
    for piece in text.split_inclusive('\n') {
        let body = piece.strip_suffix('\n').map(|body| body.strip_suffix('\r').unwrap_or(body)).unwrap_or(piece);
        let rewritten = rewrite_line(body);
        if rewritten != body {
            changed += 1;
        }
        out.push_str(&rewritten);
        out.push_str(&piece[body.len()..]);
    }
    (out, changed)
}

// ── 고친 `.claude/settings.json` ──

const SETTINGS_LABEL: &str = "settings.json";
const STOP_PATH: [&str; 2] = ["hooks", "Stop"];
/// 턴이 끝난 뒤 메시지를 기다리는 훅의 명령에 드는 글.
const STOP_COMMAND: &str = "hook claude stop";
const TOOL_HOOKS_PATH: [&str; 2] = ["hooks", "PreToolUse"];
const ALLOW_PATH: [&str; 2] = ["permissions", "allow"];
/// git 명령을 검사하는 훅의 명령에 드는 글과, 그 훅의 도구 묶음에 있던 도구와 더할 도구.
const GIT_CHECK_COMMAND: &str = "hook claude git-check";
const SHELL_TOOL: &str = "Bash";
const MESSAGE_TOOL: &str = "SendMessage";
/// 1.x 가 관리자 앱을 띄우던 허용과 2.x 의 허용.
const OLD_ALLOW: &str = "Bash(./pm-config.sh manager)";
const PM_ALLOW: &str = "Bash(pm *)";
/// `pm` 을 묻지 않게 하는 같은 뜻의 허용.
const PM_ALLOWED_BY: [&str; 3] = [PM_ALLOW, "Bash(pm:*)", "Bash"];

/// 고친 `.claude/settings.json` 을 2.x 에 맞게 바꾼 글.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarriedSettings {
    pub text: String,
    /// 옛 명령을 바꾼 줄 수.
    pub lines: usize,
    /// 그 밖에 한 일. 화면에 `, ` 로 이어 보인다.
    pub done: Vec<&'static str>,
}

/// 옛 명령의 줄을 바꾸고, 메시지를 기다리는 훅을 더하고, git 명령 검사의 도구 묶음과 관리자 앱의 허용을 한 자리씩 고친다. 다른 글은 한 글자도 바뀌지 않고, 두 번 해도
/// 같다. 설정을 읽을 수 없으면 `Err` 다.
pub fn carry_settings(settings: &str, shipped: &str) -> Result<CarriedSettings, String> {
    let (mut text, lines) = rewrite_text(settings);
    let mut done = Vec::new();
    if let Some(new) = with_stop_hook(&text, shipped)? {
        text = new;
        done.push("메시지를 기다리는 Stop 훅을 더함");
    }
    if let Some(new) = with_message_tool(&text)? {
        text = new;
        done.push("git 명령 검사에 SendMessage 를 더함");
    }
    if let Some(new) = with_pm_allowed(&text)? {
        text = new;
        done.push("`Bash(./pm-config.sh manager)` 허용을 `Bash(pm *)` 로 바꿈");
    }
    Ok(CarriedSettings { text, lines, done })
}

/// 설정에 `Bash(pm *)` 나 같은 뜻의 허용이 없어 Claude Code 가 `pm` 을 부를 때 묻는가. 설정을 읽을 수 없으면 `Err` 다.
pub fn asks_before_pm(settings: &str) -> Result<bool, String> {
    let document = read_settings(settings)?;
    Ok(!PM_ALLOWED_BY.iter().any(|command| allows(&document, command)))
}

fn read_settings(text: &str) -> Result<JValue, String> {
    parse_settings(SETTINGS_LABEL, text).map_err(|error| error.violations.join(" "))
}

/// 두 단 아래의 배열. 없거나 배열이 아니면 비어 있다.
fn rows<'a>(settings: &'a JValue, path: [&str; 2]) -> &'a [JValue] {
    match settings.get(path[0]).and_then(|outer| outer.get(path[1])) {
        Some(JValue::Arr(rows)) => rows,
        _ => &[],
    }
}

fn allows(settings: &JValue, command: &str) -> bool {
    rows(settings, ALLOW_PATH).iter().any(|row| row.as_str() == Some(command))
}

/// 훅 묶음 하나가 `command` 가 든 명령을 부르는가.
fn calls(group: &JValue, command: &str) -> bool {
    let Some(JValue::Arr(hooks)) = group.get("hooks") else { return false };
    hooks.iter().any(|hook| hook.get("command").and_then(JValue::as_str).is_some_and(|text| text.contains(command)))
}

/// git 명령 검사의 도구 묶음에 `SendMessage` 를 더한 글. 그 도구를 보는 검사가 이미 있거나 `Bash` 를 보는 검사가 없으면 None 이다.
fn with_message_tool(settings: &str) -> Result<Option<String>, String> {
    let document = read_settings(settings)?;
    let groups = rows(&document, TOOL_HOOKS_PATH);
    let checks: Vec<(usize, &str)> = groups.iter().enumerate().filter(|(_, group)| calls(group, GIT_CHECK_COMMAND)).filter_map(|(at, group)| Some((at, group.get("matcher")?.as_str()?))).collect();
    if checks.iter().any(|(_, tools)| tools.contains(MESSAGE_TOOL)) {
        return Ok(None);
    }
    let Some((at, tools)) = checks.into_iter().find(|(_, tools)| tools.split('|').any(|tool| tool == SHELL_TOOL)) else { return Ok(None) };
    let new = format!("{tools}|{MESSAGE_TOOL}");
    swap_in(settings, TOOL_HOOKS_PATH, tools, &new, &|now| rows(now, TOOL_HOOKS_PATH).get(at).and_then(|group| group.get("matcher")).and_then(JValue::as_str) == Some(&new))
}

/// 관리자 앱의 허용을 `pm` 의 허용으로 바꾼 글. 그 허용이 없거나 `pm` 의 허용이 이미 있으면 None 이다.
fn with_pm_allowed(settings: &str) -> Result<Option<String>, String> {
    let document = read_settings(settings)?;
    if !allows(&document, OLD_ALLOW) || allows(&document, PM_ALLOW) {
        return Ok(None);
    }
    swap_in(settings, ALLOW_PATH, OLD_ALLOW, PM_ALLOW, &|now| allows(now, PM_ALLOW))
}

/// 배열 `path` 에서 글 `from` 하나를 `to` 로 바꾼 글. 같은 글이 여럿이거나 주석에도 있으면, 바꾼 뒤 다시 읽은 설정이 `right` 인 자리를 고른다. 없으면 None 이다.
fn swap_in(settings: &str, path: [&str; 2], from: &str, to: &str, right: &dyn Fn(&JValue) -> bool) -> Result<Option<String>, String> {
    let (path, quoted) = (path.map(str::to_string), dumps_str(from));
    let put = |value: &str| set_literal(settings, &path, value).map_err(|error| error.to_string());
    let Some(old) = put("null")?.1 else { return Ok(None) };
    for (at, _) in old.match_indices(&quoted) {
        let edited = put(&format!("{}{}{}", &old[..at], dumps_str(to), &old[at + quoted.len()..]))?.0;
        if right(&read_settings(&edited)?) {
            return Ok(Some(edited));
        }
    }
    Ok(None)
}

/// `hooks.Stop` 의 끝에 출하 설정의 기다리는 묶음을 넣은 글. 이미 있으면 None 이다. 넣은 글 말고는 한 글자도 바뀌지 않는다. 설정이나 그 칸을 읽을 수 없으면
/// `Err` 다.
fn with_stop_hook(settings: &str, shipped: &str) -> Result<Option<String>, String> {
    let waits = |text: &str| read_settings(text).map(|document| waits_after_turn(&document));
    if waits(settings)? {
        return Ok(None);
    }
    let path = STOP_PATH.map(str::to_string);
    let value_of = |text: &str| set_literal(text, &path, "null").map(|(_, old)| old).map_err(|error| error.to_string());
    let newline = if settings.contains("\r\n") { "\r\n" } else { "\n" };
    let group = value_of(shipped)?.ok_or("출하 설정에 기다리는 훅이 없다")?.replace("\r\n", "\n").replace('\n', newline);
    let value = match value_of(settings)? {
        None => group,
        Some(old) => {
            let inner = old.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).ok_or("hooks.Stop 이 배열이 아니다")?;
            let kept = inner.trim_end();
            let added = group[1..group.len() - 1].trim_end();
            let comma = if kept.is_empty() || kept.ends_with(',') { "" } else { "," };
            format!("[{kept}{comma}{added}{}]", &inner[kept.len()..])
        }
    };
    let edited = set_literal(settings, &path, &value).map_err(|error| error.to_string())?.0;
    if waits(&edited)? { Ok(Some(edited)) } else { Err("기다리는 훅을 넣을 자리를 찾지 못했다".to_string()) }
}

fn waits_after_turn(settings: &JValue) -> bool {
    rows(settings, STOP_PATH).iter().any(|group| calls(group, STOP_COMMAND))
}

// ── 보호 영역 ──

const PROTECTED_HEADING: &str = "## 보호 영역";
/// 절에 있어도 보호할 것이 아닌 글(1.x 의 틀이 시키던 말).
const NOTHING_PROTECTED: [&str; 4] = ["없음", "none", "n/a", "-"];

/// 보호 영역 절에서 읽은 것.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Protected {
    /// `areas.md` 의 `ask` 칸에 적을 항목(`file:<경로>`).
    pub items: Vec<String>,
    /// 항목이 나왔지만 다른 글도 있는 줄. 그 글이 다른 것을 말할 수 있어 보인다.
    pub partly: Vec<String>,
    /// 경로를 읽지 못한 줄.
    pub unread: Vec<String>,
}

/// 1.x 의 `pm_role.local.md` 의 보호 영역. 줄마다 백틱 안의 글을, 백틱이 없으면 경로처럼 생긴 낱말을 읽는다. 읽지 못한 것은 줄 그대로 돌려준다.
pub fn protected_items(role_doc: &str) -> Protected {
    let mut found = Protected::default();
    let text = crate::markdown_text::without_comments(&role_doc.replace("\r\n", "\n"));
    let section = text.lines().skip_while(|line| !line.starts_with(PROTECTED_HEADING)).skip(1).take_while(|line| !line.starts_with("# ") && !line.starts_with("## "));
    for raw in section {
        let line = raw.trim().trim_start_matches(['-', '*', '+', '>', ' ']).trim();
        let said = line.trim_matches(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '.' | '*')).to_lowercase();
        let blank_place = line.starts_with("{{") && line.ends_with("}}");
        if !line.chars().any(char::is_alphanumeric) || line.starts_with("```") || NOTHING_PROTECTED.contains(&said.as_str()) || blank_place {
            continue;
        }
        // 백틱 안의 명령이나 이름은 경로가 아니다. 적지 않고 줄을 보인다.
        let (quoted, named): (Vec<&str>, Vec<&str>) = line.split('`').skip(1).step_by(2).partition(|word| looks_like_path(word));
        let plain = line.split('`').step_by(2).flat_map(|part| part.split(|c: char| c.is_whitespace() || matches!(c, ',' | '|')));
        let plain: Vec<&str> = plain.map(|word| word.trim_matches(['(', ')', '"', '\'', ':'])).filter(|word| word.chars().any(char::is_alphanumeric)).collect();
        let (paths, mut prose): (Vec<&str>, Vec<&str>) = plain.into_iter().partition(|word| quoted.is_empty() && looks_like_path(word));
        prose.extend(named);
        let words = if quoted.is_empty() { paths } else { quoted };
        let items: Vec<Option<String>> = words.iter().map(|word| file_item(word)).collect();
        if items.is_empty() || items.contains(&None) {
            found.unread.push(line.to_string());
        } else if !prose.is_empty() {
            found.partly.push(line.to_string());
        }
        for item in items.into_iter().flatten() {
            if !found.items.contains(&item) {
                found.items.push(item);
            }
        }
    }
    found
}

fn looks_like_path(word: &str) -> bool {
    word.contains(['/', '\\']) || word.trim_end_matches('.').contains('.')
}

/// 경로 하나의 `ask` 항목. 폴더 아래를 모두 이르던 `/**`, `/*`, `/` 는 뗀다. `ask` 칸이 받지 않는 글이면 None.
fn file_item(word: &str) -> Option<String> {
    let mut path = word.trim().replace('\\', "/");
    while let Some(rest) = ["/**", "/*", "/"].iter().find_map(|tail| path.strip_suffix(tail)) {
        path = rest.to_string();
    }
    let path = path.strip_prefix("./").unwrap_or(&path);
    if path.contains(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '<' | '>' | '{' | '}' | '?' | '[' | ']' | '$' | '"')) {
        return None;
    }
    let item = format!("file:{path}");
    parse_ask(&item).is_ok().then_some(item)
}

/// `ask` 칸에 `items` 를 더한 글. 이미 있는 것은 더하지 않는다. 바뀌지 않으면 None, 지금 칸을 읽을 수 없으면 `Err` 다.
pub fn with_asked(cell: &str, items: &[String]) -> Result<Option<String>, String> {
    let known = parse_ask(cell)?;
    let mut all: Vec<&str> = if known.is_empty() { Vec::new() } else { cell.split(';').map(str::trim).collect() };
    let before = all.len();
    all.extend(items.iter().filter(|item| parse_ask(item).is_ok_and(|rules| !known.contains(&rules[0]))).map(String::as_str));
    Ok((all.len() > before).then(|| all.join("; ")))
}

// ── 프로젝트가 적던 문서 둘 ──

const OLD_PLAYBOOK_LINK: &str = "[[pm_playbook";
const NEW_PLAYBOOK_LINK: &str = "[[pm_role";
const DELEGATE_TAG: &str = "`[delegate:";
/// 일을 맡기는 명령. 1.x 에서 위임 글에 맞추던 정규식을 이 명령의 글에 맞춘다.
const ASSIGN_COMMAND: &str = r"\bpm(\.exe)?\s+(--home\s+\S+\s+)?session\s+assign\b[\s\S]*";

/// `pm_playbook.local.md` 와 `pm_principles.local.md` 의 없어진 이름을 바꾼 글과, 바꾸지 못한 원칙의 줄 번호(1부터).
pub fn carry_local_doc(text: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut left = Vec::new();
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let mut line = line.to_string();
        for end in ["]]", "|"] {
            line = line.replace(&format!("{OLD_PLAYBOOK_LINK}{end}"), &format!("{NEW_PLAYBOOK_LINK}{end}"));
        }
        if line.trim_start_matches(['-', ' ', '\t']).starts_with(DELEGATE_TAG) {
            match with_shell_tag(&line) {
                Some(new) => line = new,
                None => left.push(index + 1),
            }
        }
        out.push_str(&line);
    }
    (out, left)
}

/// 위임할 때 되새기던 원칙을 `pm session assign` 을 부를 때 되새기게 한다. 새 꼴로 읽히지 않으면 None.
fn with_shell_tag(line: &str) -> Option<String> {
    let start = line.find(DELEGATE_TAG)?;
    let rest = &line[start + DELEGATE_TAG.len()..];
    let end = rest.find("]`")?;
    let old = rest[..end].trim();
    // 위임 글의 첫머리에 맞추던 것은 명령의 글에 맞지 않는다.
    if old.is_empty() || old.replace("[^", "").contains('^') {
        return None;
    }
    let new = format!("{}`[shell: {ASSIGN_COMMAND}(?:{old}){}", &line[..start], &rest[end..]);
    let (rules, broken) = parse_registry(&new, RuleLayer::Local);
    (broken == 0 && rules.first().is_some_and(|rule| rule.on == Some(RecallOn::Shell))).then_some(new)
}

// ── local.conf ──

/// `_PER_HARNESS_WINDOW_DISPLAY` — 공통 한도 옛 키 둘이 가는 자리의 표시 이름.
pub const PER_HARNESS_WINDOW_DISPLAY: &str = "harness.<name>.ctx_window_tokens";

/// v1.10 `LEGACY_KEY_MAP` — 구표기 키와 새 이름(None 은 대체 없이 제거). 선언 순서 그대로이고, v2 에 없는 키로 가던 옛 이름은 None 이다. 엔진은 이 키를 모르는 키로 보고, 다리만
/// 옮긴다(`upstream`·`upstream_rev`·`upstream_seen_rev` 별칭은 다리가 v1 local.conf 의 그 키를 지우는 데 쓴다).
pub const LEGACY_KEY_MAP: &[(&str, Option<&str>)] = &[
    ("delegate_enabled", None),
    ("delegate_timeout", None),
    ("delegate_idle_timeout", Some("delegate.idle_timeout")),
    ("additional_reviewer.enabled", None),
    ("additional_reviewer_enabled", None),
    ("external_review_enabled", None),
    ("additional_reviewer_round_limit", None),
    ("external_review_round_limit", None),
    ("external_review_incomplete_round_limit", None),
    ("additional_reviewer_incomplete_round_limit", None),
    ("external_review_wave_budget", None),
    ("additional_reviewer_wave_budget", None),
    ("additional_reviewer.wave_budget", None),
    ("review_rounds_max", None),
    ("review_paths", None),
    ("review_denylist_extra", None),
    ("external_review_timeout", None),
    ("external_review_idle_timeout", None),
    ("external_review_progress_signal", None),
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

/// 1.x 에서만 쓰던 위임과 추가 리뷰의 키인가. `delegate.<역할>[.hard].fallback.*` 는 1.x 의 대체 하네스다. 2.x 의 `delegate.developer.fallback.*` 는
/// 이름이 `fallback` 인 모듈의 값이라, v1 표지 키가 있는 `local.conf` 에서만 묻는다.
pub fn is_retired_v1_key(key: &str) -> bool {
    let parts: Vec<&str> = key.split('.').collect();
    matches!(key, "delegate.enabled" | "delegate.timeout")
        || parts[0] == "additional_reviewer"
        || matches!(parts[..], ["delegate", role, "fallback", _] | ["delegate", role, "hard", "fallback", _] if crate::conf_schema::ROLE_CHOICES.contains(&role))
}

/// 1.x 에서 위임을 꺼 둔 값(`delegate.enabled` 나 옛 이름). 켜 두었거나 적지 않았으면 None.
pub fn v1_delegate_off(values: &[(String, String)]) -> Option<&str> {
    let value = ["delegate.enabled", "delegate_enabled"].iter().find_map(|key| values.iter().find(|(known, _)| known == key)).map(|(_, value)| py_strip(value))?;
    (v1_marked(values) && !value.is_empty() && !["1", "true", "yes", "on"].contains(&value.to_lowercase().as_str())).then_some(value)
}

/// 시험 역할의 값을 처음 채울 때 베끼는 칸.
const QA_COPIED_FIELDS: [&str; 3] = ["harness", "model", "reasoning"];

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
/// 옮김은 v1.10.0 `rename_updates` 와 같은 규칙이고, 그 뒤 대체 없는 옛 키와 v1 전용 키(옮김이 만든 같은 이름 포함)를 지운다. 위임과 추가 리뷰의
/// 키를 지우고 시험 역할의 값을 developer 의 것으로 채우는 일은 [`v1_marked`] 일 때만 한다.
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
    if v1_marked(values) {
        for (key, _) in values.iter().filter(|(key, _)| is_retired_v1_key(key)) {
            put(&mut updates, key, None);
        }
        if !values.iter().any(|(key, _)| key.starts_with("delegate.qa.")) {
            for field in QA_COPIED_FIELDS {
                let developer = format!("delegate.developer.{field}");
                if let Some((_, value)) = values.iter().find(|(key, value)| *key == developer && !py_strip(value).is_empty()) {
                    put(&mut updates, &format!("delegate.qa.{field}"), Some(value.clone()));
                }
            }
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
    /// 이전이 지우는 엔진의 사본과 진입 스크립트.
    pub engine: Vec<V111Row>,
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
            "engine" => table.engine.push(row),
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

    /// 이전이 지우는 엔진의 파일의 v1.11.0 내용 해시. 1.11 이 깔지 않은 파일이면 None.
    pub fn engine_sha256(&self, rel: &str) -> Option<&str> {
        self.engine.iter().find(|row| row.path == rel).map(|row| row.sha256.as_str())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn line(text: &str) -> (String, bool) {
        let rewritten = rewrite_line(text);
        let left = !hand_fixes(&rewritten, &[]).is_empty();
        (rewritten, left)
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
            (r#""${CLAUDE_PROJECT_DIR}/.claude/delegate_channel_guard_hook.sh""#, "git-check"),
        ] {
            assert_eq!(line(&format!(r#"            "command": {old},"#)), (format!(r#"            "command": {},"#, hook(name)), false));
        }
        assert_eq!(line(r#"    "command": ".claude/ctx_statusline.sh","#), (r#"    "command": "pm hook claude statusline","#.to_string(), false));
        // exact 가 아닌 같은 낱말(인용 밖)은 표지로 남는다.
        assert_eq!(line("ctx_stop_hook.sh 를 부른다"), ("ctx_stop_hook.sh 를 부른다".to_string(), true));
    }

    /// 도구 열셋 각각 경로 꼴과 맨 이름 꼴이 같은 `pm <새> x` 줄이 되고, 대응표 글(역사선은 `/` 로 읽음)에 홈 실행 파일 자리가 없다.
    #[test]
    fn path_and_bare_forms_meet_and_map_has_no_home_binary() {
        let map = command_map();
        assert_eq!(map.tools.len(), 13);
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
        assert_eq!(once, ("a\r\npm board list\r\nPYTHONUTF8=1 x\npm board show T-1".to_string(), 2));
        assert_eq!(rewrite_text(&once.0), (once.0.clone(), 0));
        assert_eq!(rewrite_text("x\n").0, "x\n");
        // 어느 글자 사이에서도 멈추지 않는다(여러 바이트 글자를 꼴 앞뒤·가운데에 둔다).
        for around in ["", "·", "한", "`", " ", "é."] {
            for core in [".project_manager/tools/board.py list", "board.py list", "py -3.1·", "python3 ·", ".project_manager/tools/·.py", "board·.py x", "ctx_stop_hook.sh"] {
                let text = format!("{around}{core}{around}{core}{around}");
                let once = rewrite_text(&text).0;
                assert_eq!(rewrite_text(&once).0, once, "{text}");
                hand_fixes(&text, &[".project_manager/tools/·.py".to_string()]);
            }
        }
        assert_eq!(rewrite_text("").1, 0);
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
        let both = pairs(&[("ctx.nudge_pct", "20"), ("ctx_nudge_pct", "30"), ("external_review_wave_budget", "2")]);
        assert_eq!(
            bridge_conf_updates(&both).unwrap(),
            updates(&[("external_review_wave_budget", None), ("ctx_nudge_pct", None), ("ctx.checkpoint_at_pct", Some("80")), ("ctx.nudge_pct", None)])
        );
    }

    /// 1.x 의 위임과 추가 리뷰 키는 v1 표지가 있을 때만 지우고, 시험 역할은 developer 의 값으로 시작한다.
    #[test]
    fn retired_delegate_keys_leave_only_v1_conf() {
        let mut values = pairs(&[
            ("delegate.enabled", "Off"),
            ("delegate.timeout", "60"),
            ("delegate.idle_timeout", "9"),
            ("delegate.developer.harness", "codex"),
            ("delegate.developer.model", "m"),
            ("delegate.developer.reasoning", ""),
            ("delegate.developer.hard.model", "h"),
            ("delegate.developer.fallback.harness", "claude"),
            ("delegate.developer.hard.fallback.model", "x"),
            ("delegate.code-reviewer.fallback.model", "y"),
            ("additional_reviewer.mode", "auto"),
            ("delegate.model_alias.fallback.codex", "z"),
        ]);
        assert_eq!((bridge_conf_updates(&values).unwrap(), v1_delegate_off(&values)), (Vec::new(), None));
        values.push(("runtime.py".to_string(), "python3".to_string()));
        assert_eq!(
            bridge_conf_updates(&values).unwrap(),
            updates(&[
                ("runtime.py", None),
                ("delegate.enabled", None),
                ("delegate.timeout", None),
                ("delegate.developer.fallback.harness", None),
                ("delegate.developer.hard.fallback.model", None),
                ("delegate.code-reviewer.fallback.model", None),
                ("additional_reviewer.mode", None),
                ("delegate.qa.harness", Some("codex")),
                ("delegate.qa.model", Some("m")),
            ])
        );
        for removed in ["delegate.enabled", "delegate.timeout", "delegate.code-reviewer.fallback.model", "additional_reviewer.mode", "additional_reviewer.harness"] {
            assert!(crate::conf_schema::key_spec(removed).is_none(), "{removed}");
        }
        assert_eq!(v1_delegate_off(&values), Some("Off"));
        values[0].1 = "Yes".to_string();
        values.push(("delegate.qa.model".to_string(), "mine".to_string()));
        assert_eq!(v1_delegate_off(&values), None);
        assert!(bridge_conf_updates(&values).unwrap().iter().all(|(key, _)| !key.starts_with("delegate.qa.")), "사람이 정한 값은 그대로다");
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
        assert_eq!((map.tools.len(), map.gone_tools.len(), map.gone_subs.len(), map.gone_args.len(), map.exact.len(), map.marks.len()), (13, 5, 14, 25, 4, 22));
        assert_eq!(map.skills.len(), 15);
        let names: BTreeSet<&str> = map.tools.iter().map(|(old, _)| old.as_str()).chain(map.gone_tools.iter().map(|(old, _)| old.as_str())).collect();
        assert_eq!(names.len(), 18);
        assert!(map.gone_subs.iter().map(|(tool, _)| tool).chain(map.gone_args.iter().map(|(tool, _, _)| tool)).all(|tool| names.contains(tool.as_str())));
        assert!(parse_command_map("tool\tx").unwrap_err().starts_with("1째 줄"));
        assert!(parse_command_map("odd\tx\ty").is_err());
    }

    /// v1.11.0 표 — 행 수(copied 117, rendered 20, template 9), 경로 겹침 없음, 그리는 문서 넷 × 다섯 묶음, 묶음 고르기, 머리의 판.
    #[test]
    fn v111_table_parses() {
        let table = parse_v111_table(V111_TABLE_TEXT).unwrap();
        assert_eq!((table.copied.len(), table.rendered.len(), table.engine.len(), table.templates.len()), (117, 20, 308, 9));
        assert!(table.engine_sha256(".project_manager/tools/board.py").is_some() && table.engine_sha256(".project_manager/tools/my_tool.py").is_none());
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
        assert_eq!(head.len(), 4);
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

    /// 1.11 넘어가기가 남기는 이름만 고른다(이름이 비슷한 것은 아니다).
    #[test]
    fn handover_leftover_names() {
        for name in ["pm-v1.11.0", "pm-v2-abc123", "pm-v2-run", "v1-dirty.json", "v1-updated.json"] {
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

    /// 손으로 고칠 낱말과 대신 쓸 것, 줄 번호. 한 자리는 한 번만, 가장 자세한 이름으로 말한다. 이름의 일부만 같은 글은 아니다.
    #[test]
    fn hand_fixes_name_the_word_and_what_replaces_it() {
        let removed = [".opencode/pm-instructions.md", ".project_manager/wiki/pm_playbook.md", ".claude/skills/pm-update/SKILL.md", ".claude/agents/developer.md"].map(str::to_string);
        let adr = "pm adr new --title '<제목>' --summary '<한 줄>' --slug <이름>";
        let state = "pm config task todo list <task>, pm handoff --task <task> '<글>'";
        let assign = "pm session assign <세션> <티켓> '<글>'";
        for (text, want) in [
            ("`/pm-adr` 로 만든다\nmy-pm-adr, pm-adr-x, pm-qa\r\n$pm-adr, pm-dev-delegate. $pm-adr\n", vec![("pm-adr", adr, vec![1, 3]), ("pm-dev-delegate", assign, vec![3])]),
            ("x\n[`pm_state.md`](.project_manager/wiki/pm_state.md), `board.py`·pm_log.py", vec![("board.py", "pm board", vec![2]), ("pm_log.py", "pm log", vec![2]), ("pm_state", state, vec![2])]),
            (r".\pm-config.cmd manager, .\pm-config.cmd, PYTHONUTF8=1", vec![("pm-config.cmd manager", "pm desktop", vec![1]), ("pm-config.cmd", "pm config", vec![1]), ("PYTHONUTF8", "", vec![1])]),
            // 없어진 하위 명령에는 대신 쓸 것이 없고, 없어진 옵션은 그것 없이 부르는 명령을 말한다.
            ("python3 .project_manager/tools/pm_log.py migrate\nboard.py lint --gate", vec![("pm_log.py migrate", "", vec![1]), ("board.py --gate", "pm board lint", vec![2])]),
            (r"py -3 .project_manager\tools\board.py list, .project_manager\tools\", vec![("board.py", "pm board", vec![1]), (".project_manager/tools", "pm", vec![1])]),
            ("pm_delegate.py, pm_principles.py", vec![("pm_delegate.py", assign, vec![1]), ("pm_principles.py", "", vec![1])]),
            // 지운 파일의 경로는 그 경로로 말하고, 같은 줄의 다른 낱말도 빠지지 않는다.
            ("\".opencode/pm-instructions.md\" pm_state", vec![(".opencode/pm-instructions.md", "", vec![1]), ("pm_state", state, vec![1])]),
            ("pm-instructions.md 로", vec![("pm-instructions", "", vec![1])]),
            (r".claude\agents\developer.md, .claude/agents/developer.md.bak", vec![(".claude/agents/developer.md", "", vec![1])]),
            (".project_manager/wiki/pm_playbook.md\n/x/.claude/skills/pm-update/SKILL.md", vec![(".project_manager/wiki/pm_playbook.md", ".project_manager/wiki/pm_role.md", vec![1]), (".claude/skills/pm-update/SKILL.md", "pm update", vec![2])]),
            ("board.pyc my-board.py manage.py `pm board list` .claude/agents/developer.local.md", vec![]),
        ] {
            let want: Vec<HandFix> = want.into_iter().map(|(word, instead, lines)| HandFix { word: word.into(), instead: (!instead.is_empty()).then(|| instead.into()), lines }).collect();
            assert_eq!(hand_fixes(text, &removed), want, "{text}");
        }
        for (text, notice) in [("pm_playbook.md 를 본다", true), ("python3 .project_manager/tools/pm_delegate.py run", true), ("additional_reviewer.py --cluster C-a", true), ("board.py design T-1 done", true)] {
            assert_eq!(line(text), (text.to_string(), notice), "{text}");
        }
    }

    const SHIPPED_SETTINGS: &str = include_str!("../../../templates/claude_code/.claude/settings.json");

    /// 기다리는 훅만 더하고 다른 글자는 그대로다.
    #[test]
    fn settings_get_the_waiting_hook() {
        let command = r#""command": "pm --home \"${CLAUDE_PROJECT_DIR}\" hook claude stop""#;
        assert_eq!(with_stop_hook(SHIPPED_SETTINGS, SHIPPED_SETTINGS), Ok(None));
        let mine = r#"{"hooks": [{"type": "command", "command": "say done"}]}"#;
        for (settings, head, tail) in [
            ("{\n  \"a\": 1, // 주석\n  \"hooks\": {\n    \"X\": []\n  },\n  \"b\": 2\n}\n".to_string(), "{\n  \"a\": 1, // 주석\n  \"hooks\": {\n    \"X\": []", "\n  },\n  \"b\": 2\n}\n"),
            (format!("{{\n  \"hooks\": {{\n    \"Stop\": [\n      {mine}\n    ]\n  }}\n}}"), "{\n  \"hooks\": {\n    \"Stop\": [\n      {\"hooks\": [{\"type\": \"command\", \"command\": \"say done\"}]}", "\n    ]\n  }\n}"),
            ("{\r\n  \"b\": 2\r\n}\r\n".to_string(), "{\r\n  \"b\": 2", "\r\n}\r\n"),
            ("{\"hooks\": {\"Stop\": []}}".to_string(), "{\"hooks\": {\"Stop\": [", "]}}"),
        ] {
            let edited = with_stop_hook(&settings, SHIPPED_SETTINGS).unwrap().unwrap();
            assert!(edited.starts_with(head) && edited.ends_with(tail) && edited.contains(command) && edited.contains("asyncRewake"), "{edited}");
            assert_eq!(edited.contains("\r\n"), settings.contains("\r\n"));
            assert_eq!(edited.replace("\r\n", "").contains('\n'), !settings.contains("\r\n"), "줄 끝");
            assert_eq!(with_stop_hook(&edited, SHIPPED_SETTINGS), Ok(None), "두 번 넣지 않는다");
        }
        for broken in ["{\"a\": ", "[]", "{\"hooks\": []}", "{\"hooks\": {\"Stop\": {}}}"] {
            assert!(with_stop_hook(broken, SHIPPED_SETTINGS).is_err(), "{broken}");
        }
    }

    /// 도구 묶음과 허용의 두 자리만 바뀐다. 이미 맞거나 고칠 자리가 없으면 그대로다.
    #[test]
    fn edited_settings_change_in_two_places() {
        let v111 = include_str!("../../pm-cli/tests/fixtures/bridge_v111/14-settings.json").replace("\r\n", "\n");
        let lines = ["메시지를 기다리는 Stop 훅을 더함", "git 명령 검사에 SendMessage 를 더함", "`Bash(./pm-config.sh manager)` 허용을 `Bash(pm *)` 로 바꿈"];
        let carried = carry_settings(&v111, SHIPPED_SETTINGS).unwrap();
        assert_eq!((carried.lines, &carried.done[..]), (6, &lines[..]));
        let last = "Agent|Task\"";
        let swapped = rewrite_text(&v111).0.replacen(last, "Agent|Task|SendMessage\"", 1).replacen(OLD_ALLOW, PM_ALLOW, 1);
        assert_eq!(carried.text, with_stop_hook(&swapped, SHIPPED_SETTINGS).unwrap().unwrap());
        assert_eq!(carry_settings(&carried.text, SHIPPED_SETTINGS), Ok(CarriedSettings { text: carried.text.clone(), lines: 0, done: Vec::new() }), "두 번 해도 같다");
        assert!(asks_before_pm(&v111).unwrap() && !asks_before_pm(&carried.text).unwrap() && asks_before_pm("{}").unwrap());
        for (allow, asks) in [("Bash(pm:*)", false), ("Bash", false), ("Bash(pm)", true), ("Bash(pm-x *)", true)] {
            assert_eq!(asks_before_pm(&format!("{{\"permissions\": {{\"allow\": [\"Read\", \"{allow}\"]}}}}")), Ok(asks), "{allow}");
        }

        // 기다리는 훅은 이미 있다. 그 밖의 두 자리만 본다.
        let check = r#""hooks": [{"type": "command", "command": "pm hook claude git-check"}]"#;
        let mine = r#""hooks": [{"type": "command", "command": "say"}]"#;
        let whole = |allow: &str, rest: &str, groups: &str| {
            format!("{{\n  // 주석 \"Bash\"\n  \"permissions\": {{\"allow\": [{allow}], {rest}}},\n  \"hooks\": {{\"Stop\": [{{\"hooks\": [{{\"command\": \"pm hook claude stop\"}}]}}],\n    \"PreToolUse\": [{groups}]}}\n}}\n")
        };
        let other = format!("\"deny\": [\"{OLD_ALLOW}\"], \"ask\": [\"{OLD_ALLOW}\"]");
        let old = format!("\"Read\", \"{OLD_ALLOW}\"");
        for (allow, groups, want_allow, want_groups) in [
            // 1.8 의 묶음, 1.7 의 묶음.
            (old.clone(), format!("{{\"matcher\": \"Bash|PowerShell|Agent\", {check}}}"), format!("\"Read\", \"{PM_ALLOW}\""), format!("{{\"matcher\": \"Bash|PowerShell|Agent|SendMessage\", {check}}}")),
            ("\"Read\"".into(), format!("{{\"matcher\": \"Bash\", {check}}}"), "\"Read\"".into(), format!("{{\"matcher\": \"Bash|SendMessage\", {check}}}")),
            // 같은 묶음을 쓰는 사용자의 훅과, 같은 글이 든 주석이 앞에 있다.
            (
                format!("/* \"{OLD_ALLOW}\" */ \"{OLD_ALLOW}\""),
                format!("{{\"matcher\": \"Bash\", {mine}}}, /* \"Bash\" */ {{\"matcher\": \"Bash\", {check}}}"),
                format!("/* \"{OLD_ALLOW}\" */ \"{PM_ALLOW}\""),
                format!("{{\"matcher\": \"Bash\", {mine}}}, /* \"Bash\" */ {{\"matcher\": \"Bash|SendMessage\", {check}}}"),
            ),
        ] {
            for end in ["\n", "\r\n"] {
                let (from, to) = (whole(&allow, &other, &groups).replace('\n', end), whole(&want_allow, &other, &want_groups).replace('\n', end));
                assert_eq!(carry_settings(&from, SHIPPED_SETTINGS).unwrap().text, to);
            }
        }
        for (allow, groups) in [
            (String::new(), String::new()),
            (format!("\"{OLD_ALLOW}\", \"{PM_ALLOW}\""), format!("{{\"matcher\": \"Bash|SendMessage\", {check}}}")),
            ("\"Read\"".into(), format!("{{\"matcher\": \"Bash\", {check}}}, {{\"matcher\": \"SendMessage\", {check}}}")),
            ("\"Read\"".into(), format!("{{\"matcher\": \"*\", {check}}}, {{{check}}}, {{\"matcher\": \"BashOutput\", {check}}}, {{\"matcher\": \"Bash\", {mine}}}")),
        ] {
            let same = whole(&allow, &other, &groups);
            assert_eq!(carry_settings(&same, SHIPPED_SETTINGS), Ok(CarriedSettings { text: same.clone(), lines: 0, done: Vec::new() }));
        }
        assert!(carry_settings("{\"permissions\": []}", SHIPPED_SETTINGS).unwrap().text.starts_with("{\"permissions\": []"), "고칠 자리가 없으면 꼴을 묻지 않는다");
        for broken in ["", "{\"a\": ", "[]", "{\"hooks\": []}"] {
            assert!(carry_settings(broken, SHIPPED_SETTINGS).is_err(), "{broken}");
        }
    }

    /// 읽은 경로와 읽지 못한 줄이 절의 모든 줄을 덮는다.
    #[test]
    fn protected_areas_are_read_or_shown() {
        let doc = |body: &str| format!("# 문서\n\n- `src/no`\n\n## 보호 영역 (PM 수정 금지)\n\n{body}\n\n## 사용자 승인\n\n- `src/other`\n");
        for empty in ["{{PROTECTED_PATHS}} <!-- TODO: 손으로 채우세요 -->\n\n<!-- 예: src/core/**,\n 운영 config -->", "없음", "- 없음.", "(없음)", ""] {
            assert_eq!(protected_items(&doc(empty)), Protected::default(), "{empty}");
        }
        let read = protected_items(&doc(
            "- `src/core/**`\r\n- `tools/` (`pm_update` 로만 받는다)\n- src/plain 은 `pm_update` 로만\n- `tools/`, `pm_config`\n- `Makefile`\n- `pm_update --all`\n- `deploy/`, `Makefile`: 운영\n* src/a/*, ./src/b\n1. config/prod.yml 은 고치지 않는다\n- 운영 DB 스키마\n- `*.sql`\n- `gh release delete`\n- `work/pm_<N>` 과 `src\\win\\`\n- `/etc/x`\n- `src/core`\n| migrations/ | 이력 |",
        ));
        assert_eq!(read.items, ["file:src/core", "file:tools", "file:src/plain", "file:deploy", "file:src/a", "file:src/b", "file:config/prod.yml", "file:src/win", "file:migrations"]);
        assert_eq!(read.partly, ["`tools/` (`pm_update` 로만 받는다)", "src/plain 은 `pm_update` 로만", "`tools/`, `pm_config`", "`deploy/`, `Makefile`: 운영", "1. config/prod.yml 은 고치지 않는다", "| migrations/ | 이력 |"]);
        assert_eq!(read.unread, ["`Makefile`", "`pm_update --all`", "운영 DB 스키마", "`*.sql`", "`gh release delete`", "`work/pm_<N>` 과 `src\\win\\`", "`/etc/x`"]);
        assert_eq!(protected_items("## 다른 절\n- `src`\n"), Protected::default());
        assert!(crate::ask_rules::parse_ask(&read.items.join("; ")).is_ok());
    }

    #[test]
    fn asked_items_join_what_is_there() {
        let items = ["file:src/core".to_string(), "file:deploy".to_string()];
        for (cell, want) in [("", "file:src/core; file:deploy"), ("none", "file:src/core; file:deploy"), ("gh release delete; file:deploy/", "gh release delete; file:deploy/; file:src/core")] {
            assert_eq!(with_asked(cell, &items).unwrap().as_deref(), Some(want));
            assert_eq!(with_asked(want, &items), Ok(None));
        }
        assert_eq!(with_asked("none", &[]), Ok(None));
        assert!(with_asked("file:/etc", &items).is_err());
    }

    /// 위임할 때의 원칙은 맡기는 명령의 원칙이 된다. 새 꼴로 읽히지 않는 것은 그대로 두고 줄 번호를 준다.
    #[test]
    fn local_documents_lose_the_old_names() {
        use crate::principle_rules::{judge_recall, merge_layers};
        let text = "> [[pm_playbook]] 과 [[pm_playbook|운영]] [[pm_playbooks]]\r\n- `[delegate: codex|review(er)?]` 코드에만 쓴다.\n- `[delegate: (?<=x)y]` 뒤\n- `[delegate: ^너는]` 앞\n- `[shell: rm]` 그대로";
        let (new, left) = carry_local_doc(text);
        assert_eq!(left, [3, 4]);
        assert!(new.starts_with("> [[pm_role]] 과 [[pm_role|운영]] [[pm_playbooks]]\r\n- `[shell: ") && new.ends_with("- `[shell: rm]` 그대로"), "{new}");
        assert!(new.contains("- `[delegate: (?<=x)y]` 뒤\n- `[delegate: ^너는]` 앞\n"), "{new}");
        assert_eq!(carry_local_doc(&new), (new.clone(), left));
        let (rules, broken) = parse_registry(new.lines().nth(1).unwrap(), RuleLayer::Local);
        let rules = merge_layers(Vec::new(), rules);
        let recalled = |command: &str| judge_recall(&rules, broken, RecallOn::Shell, command, &BTreeSet::new()).is_some();
        assert!(recalled("pm session assign code-reviewer T-1 'x'") && recalled("pm --home /x session assign developer T-1 '첫 줄\ncodex 로'"));
        assert!(!recalled("pm session assign developer T-1 'x'") && !recalled("codex review"));
    }
}
