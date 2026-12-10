//! 핸드오프 기록 글: log 항목 뼈대와 같은 차수 갱신, pm_state 세션 구간 정리, 검증 줄, dirty-tree ack, 출하 경로 판정
//! (Python `domain/handoff_text.py`).
//!
//! 세션 정체성은 늘 task 다(log 머리 태그 `(task:<task>)`). 솔로·슬롯 세션 갈래와 옛 `N차` 글 차수는 옮기지 않았다(설계 4장).
//! log 글은 글자 그대로 받는다(CRLF 보존). 정규식 `\s`·`\w`·`\d` 는 regex crate 의 글자 종류다(공통 규칙, D16).

use crate::exit::EngineError;
use crate::identity_args::TASK_PM_STATE_EMPTY_MARKER;
use crate::platform::Os;
use crate::session_history::{extract_session_section, pm_session_entries, pm_session_marker_re, session_number, SESSION_SECTION_MARKER};
use crate::ticket_rules::py_decimal_u64;
use crate::verify_rules::{Layer, Resolved, SlotRecord, VerifyValue};
use pm_pycompat::pyfmt::{py_isspace, py_rstrip, py_strip};
use pm_pycompat::pyfnmatch::translate;
use pm_pycompat::pyjson::py_str_value;
use regex::{NoExpand, Regex, RegexBuilder};
use std::sync::OnceLock;

pub const UNFINISHED_RAW_DISPLAY_LIMIT: usize = 5;
pub const PM_STATE_LINE_WARNING_THRESHOLD: usize = 700;
pub const LOG_ARCHIVE_SUGGEST_THRESHOLD: usize = 40;
pub const SLIDING_WINDOW_SIZE: usize = 3;
pub const DIRTY_CHECK_LIST_LIMIT: usize = 20;

/// 출하 경로 glob(Python `fnmatch` 꼴). 정확 경로 다섯은 engine.manifest 의 갭을 1:1 로 닫는다.
pub const SHIPPING_GLOBS: [&str; 25] = [
    ".project_manager/tools/*",
    ".project_manager/tools/**",
    "templates/**",
    ".claude/**",
    ".opencode/**",
    "CLAUDE.md",
    "AGENTS.md",
    "**/CLAUDE.md",
    "**/AGENTS.md",
    "engine.manifest",
    "**/engine.manifest",
    "pm-*.sh",
    "pm-*.cmd",
    "requirements*.txt",
    ".project_manager/wiki/pm_role.md",
    ".project_manager/wiki/pm_playbook.md",
    ".project_manager/wiki/pm_principles.md",
    ".project_manager/wiki/README.md",
    ".project_manager/wiki/_template/**",
    ".project_manager/wiki/domain/**",
    ".project_manager/wiki/tickets/_template.md",
    ".project_manager/wiki/raw/spikes/_template.md",
    ".project_manager/wiki/pm_state.template.md",
    ".gitattributes",
    ".project_manager/.gitignore",
];

pub const PENDING_INTENT_PLACEHOLDER: &str = "<PM 손 — 다음 우선순위 + 사용자 결정 대기. board open ticket 재열거 금지.>";
/// `_PENDING_PUSH_BASELINE_REFS`.
pub const PENDING_PUSH_BASELINE_REFS: [&str; 2] = ["@{upstream}", "origin/main"];
/// log 머리 task 태그의 접두(`(task:<task>)`). bootstrap_rules 도 이것을 쓴다.
pub const TASK_TAG_PREFIX: &str = "task:";
pub const DIRTY_ACK_ENTRY_LABEL: &str = "- incident (dirty-tree ack)";
pub const VERIFY_ENTRY_LABEL: &str = "- 검증";

/// `_UNRESOLVED_BOUNDARY_ENTRY_LIMIT`.
const UNRESOLVED_BOUNDARY_ENTRY_LIMIT: usize = 10;
/// `_ENTRY_TYPE_RE`.
const ENTRY_TYPE_PATTERN: &str = r"(?:\S+|<!-- feat/fix/verify/… -->)";
/// `_TICKET_ENTRY_ID_REF`(`_TICKET_ID_BODY` 를 `[[ ]]` 로 감싸거나 그대로).
const TICKET_ENTRY_ID_PATTERN: &str =
    r"(?:\[\[T-(?:[A-Za-z0-9][A-Za-z0-9_-]*-\d+|\d+)\]\]|T-(?:[A-Za-z0-9][A-Za-z0-9_-]*-\d+|\d+))";
const HANDOFF_SUFFIX: &str = " → 다음 PM 세션";
const SESSION_ENTRIES_LABEL: &str = "- 이 세션 기록 entries:";
const NO_SESSION_ENTRIES: &str = " (이 세션 기록 entry 없음)";
const META_LINE: &str = "- 메타 학습: <PM 손 — ticket 상태에서 도출 불가한 교훈만. 없으면 \"없음\".>";
const INCIDENT_LINE: &str =
    "- 회귀/incident: <PM 손 — 검증 줄로 알 수 없는 사정(red 원인 등)과 비-자명 incident. 없으면 \"없음\". (board/git/log 대량 재열거 금지.)>";
const WARNING_HEADER_PARSE: &str =
    "같은-세션 판정 실패 — 마지막 handoff 헤더 차수 파싱 실패; 보수적으로 새 entry를 append합니다 (이중 기록 가능).";

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("상수 정규식"))
}

/// `_LOG_ENTRY_RE`.
fn log_entry_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^## \[\d{4}-\d{2}-\d{2}\]")
}

/// `_HANDOFF_HEADER_CANDIDATE_RE` — 끝 `\s*$` 가 뒤 빈 줄까지 먹을 수 있어 머리 판정은 끝 공백을 뗀 글로 한다.
fn handoff_candidate_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^## \[[^\]\n]+\]\s+handoff\s*\|\s*PM\s+.*→ 다음 PM 세션\s*$")
}

/// `_HANDOFF_HEADER_SESSION_RE` 의 `fullmatch`.
fn handoff_session_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"^(?:## \[\d{4}-\d{2}-\d{2}\] handoff \| PM (?P<num>\d+)차(?: \((?P<session>[^()]+)\))? → 다음 PM 세션)$")
}

/// `_SESSION_ENTRIES_BLOCK_RE`.
fn session_entries_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^- 이 세션 기록 entries:[^\n]*(?:\n  - ## \[[^\n]*)*")
}

/// `_NESTED_SESSION_ENTRY_RE`.
fn nested_session_entry_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^  - (## \[[^\n]+)$")
}

/// `_DIRTY_ACK_LINE_RE`.
fn dirty_ack_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| machine_line_re(DIRTY_ACK_ENTRY_LABEL))
}

/// `_VERIFY_LINE_RE`.
fn verify_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| machine_line_re(VERIFY_ENTRY_LABEL))
}

fn machine_line_re(label: &str) -> Regex {
    Regex::new(&format!(r"(?m)^{}:[^\r\n]*(?P<cr>\r?)$", regex::escape(label))).expect("이름표는 escape 를 지난다")
}

/// `_INCIDENT_LINE_RE`.
fn incident_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^- 회귀/incident:")
}

/// 이전 차 포인터 줄(범위 묶음 있음·없음).
fn prev_pointer_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^  - 이전 차 \(PM (.+?)\) = `.+?`[^\n]*$")
}

fn prev_pointer_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^  - 이전 차 \(PM .+?\) = `.+?`[^\n]*$")
}

/// `re.match(r"(\d+차)~(\d+차)", …)` — 앞 고정.
fn prev_range_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"^(\d+차)~(\d+차)")
}

fn pointer_paren_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"\(PM .+?\)")
}

/// `FORCE_HANDOFF_ENTRY_NOTE.format(slots=…)`.
pub fn force_handoff_entry_note(slots: &str) -> String {
    format!("커밋 안 한 변경 있음, 슬롯 유지: {slots}")
}

/// `len(_LOG_ENTRY_RE.findall(text))` — log 항목 머리 수.
pub fn log_entry_count(log_text: &str) -> usize {
    log_entry_re().find_iter(log_text).count()
}

/// `_log_entry_headers` — 항목 머리 줄(줄바꿈 앞까지, 끝 `\r` 을 모두 뗌), 원문 순서.
fn log_entry_headers(log_text: &str) -> Vec<&str> {
    log_entry_re()
        .find_iter(log_text)
        .map(|found| {
            let line_end = log_text[found.start()..].find('\n').map_or(log_text.len(), |offset| found.start() + offset);
            log_text[found.start()..line_end].trim_end_matches('\r')
        })
        .collect()
}

/// `_collect_session_entries(log_text, task)` 의 task 갈래 — `(머리, 경계 미해소)`. 경계는 `(task:<task>)` handoff 머리와 통째로 같은
/// 마지막 머리이고, 그 뒤의 같은 task 태그 완료형·checkpoint 머리만 모은다. 경계가 없으면 전체에서 마지막 10건이다.
pub fn collect_session_entries<'a>(log_text: &'a str, task: &str) -> (Vec<&'a str>, bool) {
    let headers = log_entry_headers(log_text);
    let task = regex::escape(task);
    let date = r"## \[\d{4}-\d{2}-\d{2}\]";
    let whole = |pattern: String| Regex::new(&format!("^(?:{pattern})$")).expect("task 이름은 escape 를 지난다");
    let handoff = whole(format!(r"{date} handoff \| PM \d+차 \({TASK_TAG_PREFIX}{task}\) → 다음 PM 세션"));
    let ticket = whole(format!(r"{date} {ENTRY_TYPE_PATTERN} \| {TICKET_ENTRY_ID_PATTERN} — .+ \({TASK_TAG_PREFIX}{task}\)"));
    let checkpoint = whole(format!(r"{date} checkpoint \| \({TASK_TAG_PREFIX}{task}\) — .+"));
    let boundary = headers.iter().rposition(|header| handoff.is_match(header));
    let after = boundary.map_or(0, |index| index + 1);
    let mut entries: Vec<&str> =
        headers[after..].iter().copied().filter(|header| ticket.is_match(header) || checkpoint.is_match(header)).collect();
    let unresolved = boundary.is_none();
    if unresolved && entries.len() > UNRESOLVED_BOUNDARY_ENTRY_LIMIT {
        entries.drain(..entries.len() - UNRESOLVED_BOUNDARY_ENTRY_LIMIT);
    }
    (entries, unresolved)
}

/// `_session_entries_text` — 0건이면 없음 글(경계 표기 없음), 그 밖은 중첩 목록.
fn session_entries_text<S: AsRef<str>>(entries: &[S], boundary_unresolved: bool) -> String {
    if entries.is_empty() {
        return NO_SESSION_ENTRIES.to_string();
    }
    let notice = if boundary_unresolved { format!(" (경계 미해소 — 최근 {UNRESOLVED_BOUNDARY_ENTRY_LIMIT}건)") } else { String::new() };
    let lines: Vec<String> = entries.iter().map(|header| format!("  - {}", header.as_ref())).collect();
    format!("{notice}\n{}", lines.join("\n"))
}

/// `build_handoff_log_skeleton` — log 에 덧붙일 handoff 항목 뼈대(끝 줄바꿈 포함). 머리 태그는 `(task:<task>)` 이고, ack 사유가
/// 있으면 검증 줄 다음에 ack 줄을 둔다.
pub fn build_handoff_log_skeleton(
    session_num: u64,
    date: &str,
    log_text: &str,
    task: &str,
    dirty_ack_note: Option<&str>,
    verify_line: &str,
) -> String {
    let (entries, unresolved) = collect_session_entries(log_text, task);
    let dirty_ack_line = match dirty_ack_note.filter(|note| !note.is_empty()) {
        Some(note) => format!("{DIRTY_ACK_ENTRY_LABEL}: {note}\n"),
        None => String::new(),
    };
    format!(
        "## [{date}] handoff | PM {session_num}차 ({TASK_TAG_PREFIX}{task}){HANDOFF_SUFFIX}\n\n{SESSION_ENTRIES_LABEL}{}\n{META_LINE}\n- pending user intent: {PENDING_INTENT_PLACEHOLDER}\n{verify_line}\n{dirty_ack_line}{INCIDENT_LINE}\n",
        session_entries_text(&entries, unresolved),
    )
}

/// 기존 handoff 항목에 ack 사유를 적을 자리가 없다(부작용 없는 상태에서 난다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyAckStampError;

impl DirtyAckStampError {
    pub const TYPE_NAME: &'static str = "DirtyAckStampError";
}

impl std::fmt::Display for DirtyAckStampError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("기존 handoff entry 가 비어 ack 사유를 기록할 자리가 없다")
    }
}

/// `_upsert_machine_line` — 기계 줄이 있으면 첫 줄만 바꾸고 원래 줄의 `\r` 을 되살린다. 없으면 `- 회귀/incident:` 줄 앞, 그것도
/// 없으면 끝(끝이 `\n`·`\r` 이 아니면 `newline` 을 먼저)에 붙인다.
fn upsert_machine_line(entry_text: &str, line_re: &Regex, line: &str, newline: &str) -> String {
    if let Some(existing) = line_re.captures(entry_text) {
        let whole = existing.get(0).expect("전체 맞음");
        let cr = existing.name("cr").map_or("", |cr| cr.as_str());
        return format!("{}{line}{cr}{}", &entry_text[..whole.start()], &entry_text[whole.end()..]);
    }
    if let Some(marker) = incident_line_re().find(entry_text) {
        return format!("{}{line}{newline}{}", &entry_text[..marker.start()], &entry_text[marker.start()..]);
    }
    let suffix = if entry_text.ends_with(['\n', '\r']) { "" } else { newline };
    format!("{entry_text}{suffix}{line}{newline}")
}

/// `upsert_dirty_ack_line` — 기존 handoff 항목의 ack 줄을 같은 자리 규칙으로 바꿔 넣는다(같은 입력이면 바이트가 같다).
/// 항목이 공백뿐이면 `DirtyAckStampError`.
pub fn upsert_dirty_ack_line(entry_text: &str, note: &str, newline: &str) -> Result<String, DirtyAckStampError> {
    if py_strip(entry_text).is_empty() {
        return Err(DirtyAckStampError);
    }
    Ok(upsert_machine_line(entry_text, dirty_ack_line_re(), &format!("{DIRTY_ACK_ENTRY_LABEL}: {note}"), newline))
}

/// `upsert_verify_line` — 기존 handoff 항목의 검증 줄을 같은 자리 규칙으로 바꿔 넣는다.
pub fn upsert_verify_line(entry_text: &str, line: &str, newline: &str) -> String {
    upsert_machine_line(entry_text, verify_line_re(), line, newline)
}

/// `_prepare_handoff_log_change` 의 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffLogChange {
    /// 같은 차수: log 전체를 고친 값.
    Update { log_text: String, preview: String },
    /// 덧붙이기: `text` 는 `"\n" + 뼈대`, `preview` 는 뼈대. 같은 차수 판정이 실패했으면 경고 한 줄.
    Append { text: String, preview: String, warning: Option<String> },
}

/// `_prepare_handoff_log_change` — 이 task 의 마지막 handoff 머리 차수가 이번 차수와 같으면 그 항목의 기계 자리(기록 목록 구획,
/// 검증 줄, ack 줄)만 고친 log 전체, 아니면 덧붙일 뼈대. 머리 차수를 읽지 못하거나 구획이 0개·2개 이상이면 경고 뒤 덧붙인다(K8).
pub fn prepare_handoff_log_change(
    log_text: &str,
    session_num: u64,
    date: &str,
    task: &str,
    dirty_ack_note: Option<&str>,
    verify_line: &str,
) -> Result<HandoffLogChange, DirtyAckStampError> {
    let own_suffix = format!(" ({TASK_TAG_PREFIX}{task}){HANDOFF_SUFFIX}");
    let candidate =
        handoff_candidate_re().find_iter(log_text).filter(|found| py_rstrip(found.as_str()).ends_with(&own_suffix)).last();
    let mut warning = None;
    if let Some(target) = candidate {
        match handoff_session_re().captures(py_rstrip(target.as_str())) {
            None => warning = Some(WARNING_HEADER_PARSE.to_string()),
            Some(parsed) if py_decimal_u64(&parsed["num"]) == Some(session_num) => {
                match same_session_update(log_text, target.start(), target.end(), task, dirty_ack_note, verify_line)? {
                    Ok(change) => return Ok(change),
                    Err(block_count) => {
                        warning = Some(format!(
                            "같은-세션 판정 실패 — 기존 handoff의 '이 세션 기록 entries' 구획 경계가 모호함(marker {block_count}개); 보수적으로 새 entry를 append합니다 (이중 기록 가능)."
                        ))
                    }
                }
            }
            Some(_) => {}
        }
    }
    let skeleton = build_handoff_log_skeleton(session_num, date, log_text, task, dirty_ack_note, verify_line);
    Ok(HandoffLogChange::Append { text: format!("\n{skeleton}"), preview: skeleton, warning })
}

/// 같은 차수 항목 갱신. 구획이 정확히 하나가 아니면 그 개수(`Err`).
fn same_session_update(
    log_text: &str,
    target_start: usize,
    target_end: usize,
    task: &str,
    dirty_ack_note: Option<&str>,
    verify_line: &str,
) -> Result<Result<HandoffLogChange, usize>, DirtyAckStampError> {
    // 항목 경계는 다음 `## [날짜]` 머리 앞. 중첩 목록의 `  - ## […]` 는 두 칸 들여 써 경계가 아니다.
    let entry_end = log_entry_re().find_at(log_text, target_end).map_or(log_text.len(), |next| next.start());
    let entry_text = &log_text[target_start..entry_end];
    let blocks: Vec<regex::Match> = session_entries_block_re().find_iter(entry_text).collect();
    let [block] = blocks.as_slice() else { return Ok(Err(blocks.len())) };
    let original = block.as_str();
    let block_newline = if original.contains("\r\n") || original.ends_with('\r') { "\r\n" } else { "\n" };
    let old_entries =
        nested_session_entry_re().captures_iter(original).map(|caps| caps.get(1).expect("머리 묶음").as_str().trim_end_matches('\r'));
    let (fresh_entries, _unresolved) = collect_session_entries(log_text, task);
    let mut entries: Vec<&str> = Vec::new();
    for header in old_entries.chain(fresh_entries) {
        if !entries.contains(&header) {
            entries.push(header);
        }
    }
    let mut refreshed = format!("{SESSION_ENTRIES_LABEL}{}", session_entries_text(&entries, false));
    if block_newline != "\n" {
        refreshed = refreshed.replace('\n', block_newline);
    }
    // 정규식은 구획 마지막 줄의 CR 을 구획에, LF 를 뒤에 남긴다. CRLF 구획이면 바꾼 글 끝의 CR 도 되살린다.
    if original.ends_with('\r') && !refreshed.ends_with('\r') {
        refreshed.push('\r');
    }
    let mut new_entry = format!("{}{refreshed}{}", &entry_text[..block.start()], &entry_text[block.end()..]);
    new_entry = upsert_verify_line(&new_entry, verify_line, block_newline);
    if let Some(note) = dirty_ack_note.filter(|note| !note.is_empty()) {
        new_entry = upsert_dirty_ack_line(&new_entry, note, block_newline)?;
    }
    let updated = format!("{}{new_entry}{}", &log_text[..target_start], &log_text[entry_end..]);
    Ok(Ok(HandoffLogChange::Update { log_text: updated, preview: format!("{refreshed}\n{verify_line}") }))
}

/// `_build_new_session_entry` — 새 세션 entry 줄(줄바꿈 포함).
fn new_session_entry(session_num: u64, date: &str, summary: &str) -> String {
    format!("  - **{session_num}차** ({date} · {summary}): {summary}.\n")
}

/// 줄 끝 바로 뒤가 `\n` 이면 그 다음 자리.
fn after_newline(text: &str, end: usize) -> usize {
    if text[end..].starts_with('\n') {
        end + 1
    } else {
        end
    }
}

fn value_error(detail: String) -> EngineError {
    EngineError::new("ValueError", detail)
}

/// `update_session_window` — pm_state 세션 식별 절에 새 세션 entry 를 넣고 3개 창을 넘으면 최저 차수 entry 를 빼 이전 차 포인터로
/// 합친다. 같은 차수가 이미 있으면 그대로. 절이 없거나 entry·빈 표식이 모두 없으면 `ValueError`, 차수 넘침은 `OverflowError`.
pub fn update_session_window(pm_state_text: &str, session_num: u64, date: &str, session_summary: &str) -> Result<String, EngineError> {
    let Some(section) = extract_session_section(pm_state_text) else {
        return Err(value_error(format!("절 제목 불일치: '{SESSION_SECTION_MARKER}' 가 pm_state.md 에서 발견되지 않았다.")));
    };
    let splice = |new_section: &str| format!("{}{new_section}{}", &pm_state_text[..section.start], &pm_state_text[section.end..]);
    let section_text = section.text;
    let existing = pm_session_entries(section_text)?;
    let new_entry = new_session_entry(session_num, date, session_summary);
    if existing.is_empty() {
        // task 생성 때 심은 빈 표식만 첫 entry 로 바꾼다. 표식 없는 변형은 추측해 고치지 않는다.
        if !section_text.contains(TASK_PM_STATE_EMPTY_MARKER) {
            return Err(value_error("절 형식 불일치: 세션 식별 절에 기존 pm 세션 entry (- **N차** ...) 가 없다.".into()));
        }
        return Ok(splice(&section_text.replacen(TASK_PM_STATE_EMPTY_MARKER, new_entry.trim_end_matches('\n'), 1)));
    }
    if existing.iter().any(|entry| entry.number == session_num) {
        return Ok(pm_state_text.to_string());
    }
    if existing.len() < SLIDING_WINDOW_SIZE {
        let last = existing.last().expect("entry 가 있다");
        let at = after_newline(section_text, last.end);
        return Ok(splice(&format!("{}{new_entry}{}", &section_text[..at], &section_text[at..])));
    }
    let oldest = existing[0];
    let pointer = prev_pointer_re().captures(section_text).map(|caps| caps.get(1).expect("범위 묶음").as_str());
    let mut new_section = format!("{}{}", &section_text[..oldest.start], &section_text[after_newline(section_text, oldest.end)..]);
    match pointer {
        Some(old_range) => {
            let new_range = match prev_range_re().captures(old_range) {
                Some(range) => format!("{}~{}차", &range[1], oldest.number),
                None => format!("{old_range}·{}차", oldest.number),
            };
            if let Some(line) = prev_pointer_line_re().find(&new_section) {
                // 바꾸는 글은 글자 그대로다(Python `re.sub` 의 치환 문법을 따르지 않는다, D1).
                let replacement = format!("(PM {new_range})");
                let new_line = pointer_paren_re().replace_all(line.as_str(), NoExpand(&replacement)).into_owned();
                new_section = format!("{}{new_line}{}", &new_section[..line.start()], &new_section[line.end()..]);
            }
        }
        None => new_section.push_str(&format!(
            "  - 이전 차 (PM {0}차~{0}차) = `log/current.md` handoff entry 단일 진실.\n",
            oldest.number
        )),
    }
    // 새 entry 는 남은 entry 가운데 가장 큰 차수 뒤(같으면 글 순서 앞의 것). 3개 이상에서 하나만 뺐으니 둘 이상 남는다.
    let mut last: Option<(u64, usize)> = None;
    for caps in pm_session_marker_re().captures_iter(&new_section) {
        let label = caps.get(1).expect("차수 묶음").as_str();
        let number = session_number(label.trim_end_matches('차'))?;
        if last.is_none_or(|(highest, _)| number > highest) {
            last = Some((number, caps.get(0).expect("전체 맞음").end()));
        }
    }
    let (_, end) = last.expect("entry 3개 이상에서 하나만 뺐다");
    let at = after_newline(&new_section, end);
    new_section.insert_str(at, &new_entry);
    Ok(splice(&new_section))
}

/// 검증 값 출처 이름(`_VERIFY_SOURCE_LABELS`).
fn source_label(layer: Layer) -> &'static str {
    match layer {
        Layer::Slot => "슬롯",
        Layer::Repo => "저장소",
    }
}

/// `verify_state_text` — 슬롯 하나의 검증 상태 한 마디. 명령 값이면 `record`(최근 기록 판정)가 있어야 한다(부르는 쪽 계약).
pub fn verify_state_text(resolved: &Resolved, record: Option<&SlotRecord>) -> String {
    let Some(value) = &resolved.value else { return "정하지 않음".into() };
    let source = source_label(resolved.source.expect("값이 있으면 출처가 있다"));
    let command = match value {
        VerifyValue::None => return format!("없음 (출처: {source})"),
        VerifyValue::Command(command) => command,
    };
    let head8 = |head: &str| head.chars().take(8).collect::<String>();
    let state = match record.expect("명령 값이면 기록 판정을 넘긴다") {
        SlotRecord::Green { head, .. } => format!("green @ {}", head8(head)),
        SlotRecord::Red { rc, head } => format!("red (rc={}) @ {}", py_str_value(Some(rc)), head8(head)),
        SlotRecord::Stale { reason, .. } => format!("stale({reason})"),
        SlotRecord::Missing => "기록 없음".into(),
    };
    format!("`{command}` (출처: {source}) {state}")
}

/// `verify_entry_line` — `- 검증: <슬롯> <상태>; …`, 슬롯이 없으면 `- 검증: <note>`.
pub fn verify_entry_line<S: AsRef<str>>(items: &[(S, S)], note: &str) -> String {
    if items.is_empty() {
        return format!("{VERIFY_ENTRY_LABEL}: {note}");
    }
    let parts: Vec<String> = items.iter().map(|(slot, text)| format!("{} {}", slot.as_ref(), text.as_ref())).collect();
    format!("{VERIFY_ENTRY_LABEL}: {}", parts.join("; "))
}

/// 출하 glob 을 묶은 정규식(OS 규칙마다 한 번). Windows 는 대소문자를 무시한다(Python `ntpath.normcase`).
fn shipping_re(os: Os) -> &'static Regex {
    static OTHER: OnceLock<Regex> = OnceLock::new();
    static WINDOWS: OnceLock<Regex> = OnceLock::new();
    let cell = if os == Os::Windows { &WINDOWS } else { &OTHER };
    cell.get_or_init(|| {
        let joined = SHIPPING_GLOBS.iter().map(|glob| translate(glob)).collect::<Vec<_>>().join("|");
        RegexBuilder::new(&joined).case_insensitive(os == Os::Windows).build().expect("상수 glob")
    })
}

/// `_path_is_shipping` — 경로가 출하 glob 하나에라도 맞는가(Python `fnmatch.fnmatch`). Windows 는 `\` 를 `/` 로 보고 대소문자를 무시한다.
pub fn path_is_shipping(path: &str, os: Os) -> bool {
    match os {
        Os::Windows => shipping_re(os).is_match(&path.replace('\\', "/")),
        Os::Other => shipping_re(os).is_match(path),
    }
}

/// `flatten_ack_reason` — 줄바꿈·탭·연속 공백(Python `str.split()`)을 공백 하나로 접은 한 줄.
pub fn flatten_ack_reason(reason: &str) -> String {
    reason.split(py_isspace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// `_format_dirty_paths` — 정렬한 경로 줄, `DIRTY_CHECK_LIST_LIMIT` 를 넘는 몫은 `… 외 N건` 한 줄.
pub fn format_dirty_paths<S: AsRef<str>>(paths: &[S]) -> Vec<String> {
    let mut ordered: Vec<&str> = paths.iter().map(AsRef::as_ref).collect();
    ordered.sort_unstable();
    let mut lines: Vec<String> = ordered.iter().take(DIRTY_CHECK_LIST_LIMIT).map(|path| format!("    {path}")).collect();
    if ordered.len() > DIRTY_CHECK_LIST_LIMIT {
        lines.push(format!("    … 외 {}건", ordered.len() - DIRTY_CHECK_LIST_LIMIT));
    }
    lines
}

/// `build_dirty_ack_note` — handoff 항목에 적는 dirty-tree ack 사유(한 줄).
pub fn build_dirty_ack_note(reason: &str, dirty_count: usize, auto: bool) -> String {
    if auto {
        return format!("사용자 명시 핸드오프 호환 신호 — dirty {dirty_count}건 잔존 (`--auto-trigger`·차단하지 않음).");
    }
    format!("{} (미커밋 {dirty_count}건 — `--ack-dirty` override).", flatten_ack_reason(reason))
}

#[cfg(test)]
mod tests {
    //! Python 시험 41개(설계 표 11-5: `test_handoff_bootstrap_verify` 5, `test_handoff_trigger` 3, `test_pm_handoff` 수집·뼈대 10과
    //! 구간 정리 10, `test_pm_handoff_failsoft` 1, `test_pm_handoff_dirty_check` 9, `test_pm_handoff_shipping` 3)와 다른 동작(D1·D2),
    //! 같은 차수 갱신, Windows 출하 규칙.
    use super::*;
    use crate::session_history::tests::{entry, state, state_with_marker, ADOPTER_PM_STATE, MARKER_VARIANTS, POINTER_1_3, PREAMBLE};
    use pm_pycompat::pyjson::JValue;

    const VERIFY_LINE: &str = "- 검증: 바뀐 슬롯 없음";
    const MIXED_SESSION_LOG: &str = "## [2026-08-01] handoff | PM 3차 (task:alpha) → 다음 PM 세션\n\n\
## [2026-08-01] complete | T-0001 — alpha 완료 (task:alpha)\n\n- alpha 본문은 수집하지 않는다.\n\
## [2026-08-01] complete | T-0002 — 다른 task 완료 (task:beta)\n\n## [2026-08-01] complete | T-0003 — legacy 무태그 완료\n\n\
## [2026-08-02] checkpoint | (task:alpha) — compaction\n\n- checkpoint 본문도 수집하지 않는다.\n\
## [2026-08-02] checkpoint | (task:beta) — manual\n\n## [2026-08-03] handoff | PM 4차 (task:alpha) → 다음 PM 세션\n\n\
## [2026-08-03] complete | T-0004 — 이번 세션 완료 (task:alpha)\n\n## [2026-08-03] complete | T-0005 — beta 완료 (task:beta)\n\n\
## [2026-08-04] checkpoint | (task:alpha) — manual\n\n## [2026-08-04] verify | T-0004 — 임의 action 완료 (task:alpha)\n";
    const CRLF_ENTRY: &str = "## [2026-08-09] handoff | PM 2차 (task:alpha) → 다음 PM 세션\r\n\r\n- 이 세션 기록 entries: (이 세션 기록 entry 없음)\r\n- 메타 학습: 없음\r\n- 회귀/incident: <PM 손>\r\n";

    fn skeleton(session_num: u64, date: &str, log_text: &str, task: &str) -> String {
        build_handoff_log_skeleton(session_num, date, log_text, task, None, VERIFY_LINE)
    }

    fn collect<'a>(log_text: &'a str, task: &str) -> Vec<&'a str> {
        collect_session_entries(log_text, task).0
    }

    fn window(text: &str, session_num: u64, date: &str, summary: &str) -> String {
        update_session_window(text, session_num, date, summary).unwrap()
    }

    fn resolved(text: Option<&str>, layer: Layer) -> Resolved {
        Resolved { value: crate::verify_rules::parse(text, layer).unwrap(), source: text.map(|_| layer) }
    }

    // ── test_handoff_bootstrap_verify ──

    #[test]
    fn verify_state_text_six_states() {
        let command = resolved(Some("command: make check"), Layer::Slot);
        let repo_command = resolved(Some("command: make check"), Layer::Repo);
        let cases = [
            (resolved(None, Layer::Slot), None, "정하지 않음"),
            (resolved(Some("none"), Layer::Repo), None, "없음 (출처: 저장소)"),
            (command.clone(), Some(SlotRecord::Green { rc: JValue::Int(0), head: "0123456789".into() }), "`make check` (출처: 슬롯) green @ 01234567"),
            (repo_command, Some(SlotRecord::Red { rc: JValue::Int(2), head: "abcdef0123".into() }), "`make check` (출처: 저장소) red (rc=2) @ abcdef01"),
            (command.clone(), Some(SlotRecord::Stale { rc: JValue::Int(0), reason: "검증 명령이 바뀌었다".into(), head: Some("x".into()) }), "`make check` (출처: 슬롯) stale(검증 명령이 바뀌었다)"),
            (command.clone(), Some(SlotRecord::Missing), "`make check` (출처: 슬롯) 기록 없음"),
        ];
        for (resolved, record, expected) in cases {
            assert_eq!(verify_state_text(&resolved, record.as_ref()), expected);
        }
        // rc 는 Python `str()`(글 "2" 도 rc=2), head 앞 8글자는 글자 수다.
        let red = SlotRecord::Red { rc: JValue::Str("2".into()), head: "가나다라마바사아자".into() };
        assert_eq!(verify_state_text(&command, Some(&red)), "`make check` (출처: 슬롯) red (rc=2) @ 가나다라마바사아");
    }

    #[test]
    fn verify_entry_line_lists_slots_or_the_reason() {
        let items = [("work/a_1", "정하지 않음"), ("work/b_1", "없음 (출처: 슬롯)")];
        assert_eq!(verify_entry_line(&items, ""), "- 검증: work/a_1 정하지 않음; work/b_1 없음 (출처: 슬롯)");
        assert_eq!(verify_entry_line::<&str>(&[], "보유 슬롯 없음"), "- 검증: 보유 슬롯 없음");
        assert_eq!(verify_entry_line::<&str>(&[], "바뀐 슬롯 없음"), "- 검증: 바뀐 슬롯 없음");
    }

    #[test]
    fn upsert_verify_line_replaces_inserts_appends_and_keeps_crlf() {
        let line = "- 검증: work/a_1 정하지 않음";
        let with_line = "## h\r\n- 검증: 옛 상태\r\n- 회귀/incident: 없음\r\n";
        let replaced = upsert_verify_line(with_line, line, "\r\n");
        assert_eq!(replaced, format!("## h\r\n{line}\r\n- 회귀/incident: 없음\r\n"));
        assert_eq!(upsert_verify_line(&replaced, line, "\r\n"), replaced);
        let old_entry = "## h\n- pending user intent: x\n- 회귀/incident: 없음\n";
        assert_eq!(upsert_verify_line(old_entry, line, "\n"), format!("## h\n- pending user intent: x\n{line}\n- 회귀/incident: 없음\n"));
        assert_eq!(upsert_verify_line("## h\n- 메모", line, "\n"), format!("## h\n- 메모\n{line}\n"));
        // 끝이 CR 이면 줄바꿈을 먼저 붙이지 않는다. 같은 줄이 둘이면 첫 줄만 바꾼다.
        assert_eq!(upsert_verify_line("## h\r", line, "\r\n"), format!("## h\r{line}\r\n"));
        let twice = "## h\n- 검증: a\n- 검증: b\n";
        assert_eq!(upsert_verify_line(twice, line, "\n"), format!("## h\n{line}\n- 검증: b\n"));
    }

    #[test]
    fn machine_line_upsert_puts_both_kinds_in_the_same_place() {
        for (label, is_ack) in [(DIRTY_ACK_ENTRY_LABEL, true), (VERIFY_ENTRY_LABEL, false)] {
            let new_line = format!("{label}: 새 값");
            let cases = [
                (format!("## h\n{label}: 옛 값\n- 회귀/incident: 없음\n"), "\n", format!("## h\n{new_line}\n- 회귀/incident: 없음\n")),
                ("## h\n- pending user intent: x\n- 회귀/incident: 없음\n".to_string(), "\n", format!("## h\n- pending user intent: x\n{new_line}\n- 회귀/incident: 없음\n")),
                ("## h\n- 메모".to_string(), "\n", format!("## h\n- 메모\n{new_line}\n")),
                (format!("## h\r\n{label}: 옛 값\r\n- 회귀/incident: 없음\r\n"), "\r\n", format!("## h\r\n{new_line}\r\n- 회귀/incident: 없음\r\n")),
            ];
            for (entry, newline, expected) in cases {
                let got = if is_ack { upsert_dirty_ack_line(&entry, "새 값", newline).unwrap() } else { upsert_verify_line(&entry, &new_line, newline) };
                assert_eq!(got, expected, "{label} {entry:?}");
            }
        }
    }

    #[test]
    fn new_skeleton_carries_the_engine_line_and_no_count_instruction() {
        let sk = build_handoff_log_skeleton(3, "2026-11-23", "", "alpha", None, "- 검증: 보유 슬롯 없음");
        assert!(sk.contains(&format!("- pending user intent: {PENDING_INTENT_PLACEHOLDER}\n- 검증: 보유 슬롯 없음\n- 회귀/incident:")));
        assert!(!sk.contains("N passed"));
    }

    // ── test_handoff_trigger ──

    #[test]
    fn interactive_skeleton_marks_no_session_entries() {
        let sk = skeleton(9, "2026-06-14", "", "alpha");
        assert!(sk.contains("- 이 세션 기록 entries: (이 세션 기록 entry 없음)"));
        assert!(sk.contains(&format!("- pending user intent: {PENDING_INTENT_PLACEHOLDER}")));
    }

    #[test]
    fn interactive_skeleton_task_entries_are_scoped() {
        let log = "## [2026-06-13] handoff | PM 3차 (task:alpha) → 다음 PM 세션\n## [2026-06-14] complete | T-0548 — 다른 task (task:beta)\n## [2026-06-14] complete | T-0549 — 자기 완료 (task:alpha)\n## [2026-06-14] checkpoint | (task:alpha) — compaction\n";
        let sk = skeleton(4, "2026-06-14", log, "alpha");
        assert!(sk.contains("T-0549 — 자기 완료 (task:alpha)") && sk.contains("checkpoint | (task:alpha) — compaction"));
        assert!(!sk.contains("T-0548 — 다른 task (task:beta)"));
    }

    #[test]
    fn interactive_skeleton_lean_schema() {
        let sk = skeleton(9, "2026-06-14", "", "alpha");
        assert!(sk.starts_with("## [2026-06-14] handoff | PM 9차 (task:alpha) → 다음 PM 세션"));
        for present in ["- 이 세션 기록 entries:", "- 메타 학습:", "- pending user intent:", "- 회귀/incident:"] {
            assert!(sk.contains(present), "{present}");
        }
        assert!(sk.contains(&format!("{VERIFY_LINE}\n- 회귀/incident:")));
        for absent in ["N passed", "- 읽기 범위:", "대화 thread-tail", "ctx-trigger", "reason="] {
            assert!(!sk.contains(absent), "{absent}");
        }
    }

    // ── test_pm_handoff: 수집·뼈대 ──

    #[test]
    fn collect_session_entries_filters_mixed_task_log() {
        assert_eq!(
            collect(MIXED_SESSION_LOG, "alpha"),
            [
                "## [2026-08-03] complete | T-0004 — 이번 세션 완료 (task:alpha)",
                "## [2026-08-04] checkpoint | (task:alpha) — manual",
                "## [2026-08-04] verify | T-0004 — 임의 action 완료 (task:alpha)",
            ]
        );
    }

    #[test]
    fn session_entries_collect_canonical_wikilink_ticket_headings() {
        // 완료 머리는 Python `finish_record.build_log_skeleton("T-service-a-001", "완료 entry", 1, 2, entry_type="fix",
        // date="2026-08-06", task="alpha")` 의 첫 줄과 `[[ ]]` 를 뗀 옛 꼴.
        let boundary = "## [2026-08-05] handoff | PM 2차 (task:alpha) → 다음 PM 세션";
        for heading in ["## [2026-08-06] fix | [[T-service-a-001]] — 완료 entry (task:alpha)", "## [2026-08-06] fix | T-service-a-001 — 완료 entry (task:alpha)"] {
            let log = format!("{boundary}\n\n{heading}\n\n- board: 1 → 2\n");
            let sk = skeleton(3, "2026-08-07", &log, "alpha");
            assert_eq!(sk.matches(&format!("  - {heading}")).count(), 1, "{heading}");
        }
    }

    #[test]
    fn slot_session_uses_own_previous_handoff_as_boundary() {
        let log = "## [2026-08-01] handoff | PM 1차 (task:mytask) → 다음 PM 세션\n## [2026-08-01] feat | T-0001 — 이전 slot 세션 완료 (task:mytask)\n## [2026-08-02] handoff | PM 1차 (task:other) → 다음 PM 세션\n## [2026-08-02] fix | T-0002 — 다른 slot 완료 (task:other)\n## [2026-08-03] handoff | PM 2차 (task:mytask) → 다음 PM 세션\n## [2026-08-03] verify | T-0003 — 현재 slot 세션 완료 (task:mytask)\n";
        let sk = skeleton(3, "2026-08-04", log, "mytask");
        assert!(sk.contains("verify | T-0003 — 현재 slot 세션 완료"));
        assert!(!sk.contains("feat | T-0001 — 이전 slot 세션 완료") && !sk.contains("fix | T-0002 — 다른 slot 완료"));
    }

    #[test]
    fn slot_session_collects_only_own_tag_across_concurrent_slot_order() {
        let log = "## [2026-08-01] handoff | PM 1차 (task:mytask) → 다음 PM 세션\n## [2026-08-02] feat | T-0001 — slot1 완료 (task:mytask)\n## [2026-08-03] handoff | PM 1차 (task:other) → 다음 PM 세션\n## [2026-08-04] fix | T-0002 — slot2 완료 (task:other)\n## [2026-08-05] verify | T-0003 — legacy 무태그 혼입 후보\n## [2026-08-06] complete | T-0004 — slot1 후속 완료 (task:mytask)\n";
        assert_eq!(
            collect(log, "mytask"),
            ["## [2026-08-02] feat | T-0001 — slot1 완료 (task:mytask)", "## [2026-08-06] complete | T-0004 — slot1 후속 완료 (task:mytask)"]
        );
    }

    #[test]
    fn task_first_handoff_collects_all_own_tagged_entries() {
        let log = "## [2026-08-01] feat | T-0001 — 첫 task 완료 (task:alpha)\n## [2026-08-02] handoff | PM 9차 (task:other) → 다음 PM 세션\n## [2026-08-03] fix | T-0002 — 두 번째 task 완료 (task:alpha)\n";
        assert_eq!(
            collect_session_entries(log, "alpha"),
            (vec!["## [2026-08-01] feat | T-0001 — 첫 task 완료 (task:alpha)", "## [2026-08-03] fix | T-0002 — 두 번째 task 완료 (task:alpha)"], true)
        );
    }

    #[test]
    fn collect_session_entries_unresolved_boundary_caps_old_red_104() {
        let log: String =
            (1..105).map(|index| format!("## [2026-08-01] feat | T-{index:04} — adopter entry {index} (task:alpha)")).collect::<Vec<_>>().join("\n");
        let entries = collect(&log, "alpha");
        assert_eq!(entries.len(), 10);
        assert!(entries[0].ends_with("T-0095 — adopter entry 95 (task:alpha)"));
        assert!(entries[9].ends_with("T-0104 — adopter entry 104 (task:alpha)"));
        let sk = build_handoff_log_skeleton(1, "2026-08-02", &log, "alpha", None, VERIFY_LINE);
        assert!(sk.contains("(경계 미해소 — 최근 10건)") && !sk.contains("T-0094 — adopter entry 94"));
    }

    #[test]
    fn collect_session_entries_matches_placeholder_type_and_wide_ticket_id() {
        let log = "## [2026-08-01] handoff | PM 1차 (task:alpha) → 다음 PM 세션\n## [2026-08-02] <!-- feat/fix/verify/… --> | T-12345 — 미채움 (task:alpha)\n";
        assert_eq!(collect(log, "alpha"), ["## [2026-08-02] <!-- feat/fix/verify/… --> | T-12345 — 미채움 (task:alpha)"]);
        // 통째로 같아야 한다: 태그가 가운데 있거나 뒤에 공백이 붙으면 받지 않는다(설계 민감도 2). 끝 `\r` 은 뗀다.
        let odd = "## [2026-08-01] handoff | PM 1차 (task:alpha) → 다음 PM 세션\r\n## [2026-08-02] fix | T-1 — a (task:alpha) 뒤\n## [2026-08-02] fix | T-2 — b (task:alpha) \n## [2026-08-02] fix | T-3 — c (task:alpha)\r\r\n";
        assert_eq!(collect_session_entries(odd, "alpha"), (vec!["## [2026-08-02] fix | T-3 — c (task:alpha)"], false));
    }

    #[test]
    fn handoff_skeleton_lists_only_collected_entry_headers() {
        let sk = skeleton(5, "2026-08-05", MIXED_SESSION_LOG, "alpha");
        assert!(sk.contains("- 이 세션 기록 entries:\n"));
        assert!(sk.contains("  - ## [2026-08-03] complete | T-0004 — 이번 세션 완료 (task:alpha)"));
        assert!(sk.contains("  - ## [2026-08-04] checkpoint | (task:alpha) — manual"));
        for absent in ["alpha 본문은 수집하지 않는다", "읽기 범위", "대화 thread-tail"] {
            assert!(!sk.contains(absent), "{absent}");
        }
    }

    #[test]
    fn handoff_skeleton_marks_empty_session_entries() {
        let sk = skeleton(1, "2026-08-05", "", "alpha");
        assert!(sk.contains("- 이 세션 기록 entries: (이 세션 기록 entry 없음)") && !sk.contains("경계 미해소"));
    }

    #[test]
    fn handoff_skeleton_multi_inserts_session_tag() {
        let sk = skeleton(7, "2026-07-10", "", "mytask");
        assert_eq!(sk.lines().next(), Some("## [2026-07-10] handoff | PM 7차 (task:mytask) → 다음 PM 세션"));
        assert!(!sk.contains("work/"));
        let with_ack = build_handoff_log_skeleton(7, "2026-07-10", "", "mytask", Some("사유"), VERIFY_LINE);
        assert!(with_ack.contains(&format!("{VERIFY_LINE}\n{DIRTY_ACK_ENTRY_LABEL}: 사유\n- 회귀/incident:")));
        assert_eq!(build_handoff_log_skeleton(7, "2026-07-10", "", "mytask", Some(""), VERIFY_LINE), sk, "빈 사유는 줄이 없다");
    }

    // ── test_pm_handoff: 구간 정리 ──

    #[test]
    fn update_session_window_adds_new_removes_oldest() {
        let out = window(&state(&[&entry(4), &entry(5), &entry(6)], POINTER_1_3, true), 7, "2026-06-15", "새 요약");
        assert!(out.contains("**7차**") && !out.contains("**4차**") && out.contains("**5차**") && out.contains("**6차**"));
    }

    #[test]
    fn update_session_window_advances_prev_pointer() {
        let out = window(&state(&[&entry(4), &entry(5), &entry(6)], POINTER_1_3, true), 7, "2026-06-15", "새 요약");
        assert!(out.contains("이전 차 (PM 1차~4차)") && !out.contains("이전 차 (PM 1차~3차)"));
    }

    #[test]
    fn update_session_window_idempotent_on_same_session() {
        let doc = state(&[&entry(4), &entry(5), &entry(6)], POINTER_1_3, true);
        assert_eq!(window(&doc, 6, "2026-06-15", "중복"), doc);
    }

    #[test]
    fn update_session_window_missing_anchor_raises() {
        let error = update_session_window("# no marker\n", 7, "2026-06-15", "x").unwrap_err();
        assert_eq!(error.kind, "ValueError");
        assert_eq!(error.detail, "절 제목 불일치: '## 세션 식별 (현재까지 사용된 이름)' 가 pm_state.md 에서 발견되지 않았다.");
    }

    #[test]
    fn update_session_window_no_existing_entry_raises() {
        let error = update_session_window(&state(&[], POINTER_1_3, true), 7, "2026-06-15", "x").unwrap_err();
        assert_eq!(error.kind, "ValueError");
        assert_eq!(error.detail, "절 형식 불일치: 세션 식별 절에 기존 pm 세션 entry (- **N차** ...) 가 없다.");
    }

    /// task 생성 때 심는 빈 표식(값은 Python `identity_args.TASK_PM_STATE_EMPTY_MARKER` 글자 그대로, 상수가 바뀌면 실패한다).
    const EMPTY_MARKER_LINE: &str = "  - (아직 완료된 task 세션 없음)";

    fn marker_state() -> String {
        state(&[], "", true).replace("최근 N 차 (sliding window, 기본 3 차):\n", &format!("최근 N 차 (sliding window, 기본 3 차):\n{EMPTY_MARKER_LINE}\n"))
    }

    #[test]
    fn update_session_window_initializes_new_task_marker() {
        let out = window(&marker_state(), 1, "2026-07-23", "첫 task 세션");
        assert!(!out.contains(EMPTY_MARKER_LINE));
        assert!(out.contains("  - **1차** (2026-07-23 · 첫 task 세션): 첫 task 세션.\n"), "{out}");
    }

    #[test]
    fn update_session_window_fills_three_before_evicting_oldest() {
        let mut text = marker_state();
        let mut observed = Vec::new();
        for session_num in 1..5 {
            text = window(&text, session_num, &format!("2026-07-2{session_num}"), &format!("summary-{session_num}"));
            let section = extract_session_section(&text).unwrap();
            observed.push(pm_session_entries(section.text).unwrap().iter().map(|entry| entry.number).collect::<Vec<_>>());
        }
        assert_eq!(observed, [vec![1], vec![1, 2], vec![1, 2, 3], vec![2, 3, 4]]);
        // 같은 차수 다시 실행은 바이트가 같다.
        assert_eq!(window(&text, 4, "2026-07-24", "summary-4"), text);
    }

    #[test]
    fn update_session_window_preserves_outside_section() {
        let out = window(&state(&[&entry(4), &entry(5), &entry(6)], POINTER_1_3, true), 7, "2026-06-15", "새 요약");
        assert!(out.starts_with(PREAMBLE) && out.contains("진행 중인 의사결정"));
    }

    #[test]
    fn update_session_window_applies_on_anchor_variants() {
        for marker in MARKER_VARIANTS {
            let doc = state_with_marker(marker, &[&entry(4), &entry(5), &entry(6)], POINTER_1_3, true);
            let out = window(&doc, 7, "2026-06-15", "새 요약");
            assert!(out.contains("**7차**") && !out.contains("**4차**") && out.contains("**5차**") && out.contains("**6차**"));
            assert!(out.contains("이전 차 (PM 1차~4차)") && out.contains(marker));
            assert!(out.starts_with(PREAMBLE) && out.contains("진행 중인 의사결정"));
        }
    }

    #[test]
    fn update_session_window_adopter_shape() {
        let out = window(ADOPTER_PM_STATE, 10, "2026-07-06", "핸드오프 복구");
        assert!(out.contains("**10차**") && !out.contains("**7차**") && out.contains("**8차**") && out.contains("**9차**"));
        assert!(out.contains("이전 차 (PM 4차~7차)"));
    }

    #[test]
    fn update_session_window_raises_when_anchor_absent() {
        let text = "# PM State\n\n## 현재 세션 요약\n\n세션 식별 절이 없는 채택자 pm_state.\n\n## 진행 중인 의사결정\n\n표 내용.\n";
        assert_eq!(update_session_window(text, 5, "2026-07-06", "요약").unwrap_err().kind, "ValueError");
    }

    #[test]
    fn update_session_window_pointer_forms_and_order() {
        // 포인터 없음: 빠진 차수로 포인터를 절 끝에 붙인다. 범위가 아닌 포인터는 `·N차` 를 붙인다.
        let out = window(&state(&[&entry(4), &entry(5), &entry(6)], "", false), 7, "2026-06-15", "s");
        assert!(out.ends_with("  - **7차** (2026-06-15 · s): s.\n  - 이전 차 (PM 4차~4차) = `log/current.md` handoff entry 단일 진실.\n"), "{out}");
        let single = "  - 이전 차 (PM 3차) = `log/current.md` x.\n";
        assert!(window(&state(&[&entry(4), &entry(5), &entry(6)], single, true), 7, "d", "s").contains("이전 차 (PM 3차·4차)"));
        // 글 순서 6·4·5: 새 entry 는 가장 큰 차수 entry 뒤.
        let shuffled = window(&state(&[&entry(6), &entry(4), &entry(5)], POINTER_1_3, true), 7, "d", "s");
        let section = extract_session_section(&shuffled).unwrap();
        let in_text_order: Vec<u64> = pm_session_marker_re().captures_iter(section.text).map(|c| session_number(c[1].trim_end_matches('차')).unwrap()).collect();
        assert_eq!(in_text_order, [6, 7, 5]);
    }

    #[test]
    fn update_session_window_pointer_text_is_literal() {
        // D1: Python `re.sub` 은 바꿀 글의 `\d` 를 re.error, `\n` 을 줄바꿈으로 읽는다. Rust 는 글자 그대로다. `$1x` 도 그대로(두 판 같음).
        for range in [r"C:\dir", r"a\n", "$1x", r"\g<0>"] {
            let pointer = format!("  - 이전 차 (PM {range}) = `log/current.md` x.\n");
            let out = window(&state(&[&entry(4), &entry(5), &entry(6)], &pointer, true), 7, "d", "s");
            assert!(out.contains(&format!("  - 이전 차 (PM {range}·4차) = `log/current.md` x.\n")), "{range}: {out}");
        }
        // 한 줄의 `(PM …)` 괄호는 모두 바뀐다.
        let two = "  - 이전 차 (PM 1차~3차) = `log/current.md` (PM y) 끝.\n";
        let out = window(&state(&[&entry(4), &entry(5), &entry(6)], two, true), 7, "d", "s");
        assert!(out.contains("  - 이전 차 (PM 1차~4차) = `log/current.md` (PM 1차~4차) 끝.\n"), "{out}");
    }

    #[test]
    fn update_session_window_overflow_is_engine_error() {
        // D2: 21자리 차수는 OverflowError(Python 은 큰 정수).
        let huge = state(&["  - **184467440737095516150차** x\n"], "", true);
        assert_eq!(update_session_window(&huge, 7, "d", "s").unwrap_err().kind, "OverflowError");
    }

    // ── test_pm_handoff_dirty_check ──

    #[test]
    fn flatten_ack_reason_is_single_line() {
        let cases = [
            ("한 줄 사유", "한 줄 사유"),
            ("앞\n## [2026-08-09] handoff | PM 9차 → 다음 PM 세션", "앞 ## [2026-08-09] handoff | PM 9차 → 다음 PM 세션"),
            ("CR\r\n뒤", "CR 뒤"),
            ("탭\t과   연속   공백", "탭 과 연속 공백"),
        ];
        for (raw, expected) in cases {
            let flat = flatten_ack_reason(raw);
            assert_eq!(flat, expected);
            assert!(!flat.contains('\n') && !flat.contains('\r'));
        }
        assert_eq!(flatten_ack_reason("a\u{2028}b\u{1c}c\u{a0}"), "a b c", "Python str.split() 의 공백");
    }

    #[test]
    fn upsert_dirty_ack_line_replaces_existing() {
        let entry = format!("## [2026-08-09] handoff | PM 2차 → 다음 PM 세션\n\n- 이 세션 기록 entries: (없음)\n{DIRTY_ACK_ENTRY_LABEL}: 옛 사유\n- 회귀/incident: <PM 손>\n");
        let updated = upsert_dirty_ack_line(&entry, "새 사유", "\n").unwrap();
        assert!(!updated.contains("옛 사유") && updated.contains(&format!("{DIRTY_ACK_ENTRY_LABEL}: 새 사유")));
        assert_eq!(updated.matches(DIRTY_ACK_ENTRY_LABEL).count(), 1);
    }

    #[test]
    fn upsert_dirty_ack_line_inserts_before_incident() {
        let entry = "## [2026-08-09] handoff | PM 2차 → 다음 PM 세션\n\n- 이 세션 기록 entries: (없음)\n- 회귀/incident: <PM 손>\n";
        let updated = upsert_dirty_ack_line(entry, "사유", "\n").unwrap();
        let lines: Vec<&str> = updated.lines().collect();
        let incident = lines.iter().position(|line| *line == "- 회귀/incident: <PM 손>").unwrap();
        assert_eq!(lines[incident - 1], format!("{DIRTY_ACK_ENTRY_LABEL}: 사유"));
    }

    #[test]
    fn upsert_dirty_ack_line_appends_when_no_anchor() {
        let entry = "## [2026-08-09] handoff | PM 2차 → 다음 PM 세션\n\n- 메타 학습: 없음\n";
        assert!(upsert_dirty_ack_line(entry, "사유", "\n").unwrap().ends_with(&format!("{DIRTY_ACK_ENTRY_LABEL}: 사유\n")));
    }

    #[test]
    fn upsert_dirty_ack_line_preserves_crlf_terminator() {
        let inserted = upsert_dirty_ack_line(CRLF_ENTRY, "사유", "\r\n").unwrap();
        let ack: Vec<&str> = inserted.split("\r\n").filter(|line| line.starts_with(DIRTY_ACK_ENTRY_LABEL)).collect();
        assert_eq!(ack, [format!("{DIRTY_ACK_ENTRY_LABEL}: 사유")]);
        assert!(!inserted.replace("\r\n", "").contains('\n'));
        let replaced = upsert_dirty_ack_line(&inserted, "새 사유", "\r\n").unwrap();
        assert!(!replaced.replace("\r\n", "").contains('\n'));
        assert!(replaced.contains(&format!("{DIRTY_ACK_ENTRY_LABEL}: 새 사유\r\n")));
    }

    #[test]
    fn upsert_dirty_ack_line_crlf_replacement_is_byte_idempotent() {
        let once = upsert_dirty_ack_line(CRLF_ENTRY, "같은 사유", "\r\n").unwrap();
        assert_eq!(upsert_dirty_ack_line(&once, "같은 사유", "\r\n").unwrap(), once);
    }

    #[test]
    fn upsert_dirty_ack_line_raises_when_unstampable() {
        let error = upsert_dirty_ack_line("   \n", "사유", "\n").unwrap_err();
        assert_eq!((DirtyAckStampError::TYPE_NAME, error.to_string().as_str()), ("DirtyAckStampError", "기존 handoff entry 가 비어 ack 사유를 기록할 자리가 없다"));
    }

    #[test]
    fn format_dirty_paths_folds_over_limit() {
        let paths: Vec<String> = (0..DIRTY_CHECK_LIST_LIMIT + 5).map(|index| format!("f{index:03}.md")).collect();
        let lines = format_dirty_paths(&paths);
        assert_eq!(lines.len(), DIRTY_CHECK_LIST_LIMIT + 1);
        assert_eq!(lines.last().unwrap().trim(), "… 외 5건");
    }

    #[test]
    fn format_dirty_paths_keeps_all_within_limit() {
        assert_eq!(format_dirty_paths(&["b.md", "a.md"]), ["    a.md", "    b.md"]);
    }

    // ── test_pm_handoff_shipping ──

    #[test]
    fn template_lookalikes_are_not_shipping() {
        for path in ["tests/fixtures/_template.md", "tests/fixtures/foo.template.md", ".project_manager/wiki/decisions/foo.template.md", "some/nested/dir/.gitignore"] {
            assert!(!path_is_shipping(path, Os::Other), "{path}");
        }
    }

    #[test]
    fn manifest_gap_paths_now_shipping() {
        for path in [".gitattributes", ".project_manager/.gitignore", ".project_manager/wiki/pm_state.template.md", ".project_manager/wiki/raw/spikes/_template.md", ".project_manager/wiki/tickets/_template.md"] {
            assert!(path_is_shipping(path, Os::Other), "{path}");
        }
    }

    #[test]
    fn retired_root_regression_workflow_is_not_shipping() {
        assert!(!path_is_shipping(".github/workflows/regression.yml", Os::Other));
    }

    #[test]
    fn shipping_windows_rule_folds_case_and_backslash() {
        // VM 실측(Python 3.12 `fnmatch.fnmatch` on Windows): 대소문자 무시, `\` 는 `/` 와 같다. Linux 규칙은 둘 다 구분한다.
        for (path, windows) in [("TEMPLATES/x", true), ("Templates\\x", true), ("pm-x.SH", true), ("Requirements-dev.TXT", true), ("tests/x.py", false)] {
            assert_eq!(path_is_shipping(path, Os::Windows), windows, "{path}");
            assert!(!path_is_shipping(path, Os::Other), "{path}");
        }
        assert!(path_is_shipping("templates/x", Os::Other) && path_is_shipping("pm-x.sh", Os::Other));
    }

    // ── 같은 차수 다시 실행(설계 6.2절) ──

    #[test]
    fn prepare_updates_same_session_entry_in_place() {
        let log = format!(
            "# log\n\n## [2026-08-01] handoff | PM 3차 (task:alpha) → 다음 PM 세션\n\n- 이 세션 기록 entries:\n  - ## [2026-08-01] fix | T-0001 — a (task:alpha)\n- 메타 학습: 없음\n- pending user intent: x\n- 검증: 옛\n- 회귀/incident: 없음\n\n## [2026-08-02] fix | T-0002 — b (task:alpha)\n"
        );
        let change = prepare_handoff_log_change(&log, 3, "2026-08-02", "alpha", None, VERIFY_LINE).unwrap();
        let HandoffLogChange::Update { log_text, preview } = change else { panic!("갱신이어야 한다") };
        assert!(log_text.contains("- 이 세션 기록 entries:\n  - ## [2026-08-01] fix | T-0001 — a (task:alpha)\n  - ## [2026-08-02] fix | T-0002 — b (task:alpha)\n"));
        assert!(log_text.contains(&format!("{VERIFY_LINE}\n- 회귀/incident: 없음")) && !log_text.contains("- 검증: 옛"));
        assert_eq!(preview, format!("- 이 세션 기록 entries:\n  - ## [2026-08-01] fix | T-0001 — a (task:alpha)\n  - ## [2026-08-02] fix | T-0002 — b (task:alpha)\n{VERIFY_LINE}"));
        // 다시 실행해도 바이트가 같다.
        let again = prepare_handoff_log_change(&log_text, 3, "2026-08-02", "alpha", None, VERIFY_LINE).unwrap();
        assert_eq!(again, HandoffLogChange::Update { log_text: log_text.clone(), preview });
        // 다른 차수는 덧붙인다(LF 뼈대).
        let HandoffLogChange::Append { text, preview, warning } = prepare_handoff_log_change(&log, 4, "2026-08-02", "alpha", None, VERIFY_LINE).unwrap() else { panic!() };
        assert_eq!((text, warning), (format!("\n{preview}"), None));
    }

    #[test]
    fn prepare_keeps_crlf_in_same_session_update() {
        let log = "## [2026-08-01] handoff | PM 3차 (task:alpha) → 다음 PM 세션\r\n\r\n- 이 세션 기록 entries:\r\n  - ## [2026-08-01] fix | T-0001 — a (task:alpha)\r\n- 메타 학습: 없음\r\n- 회귀/incident: 없음\r\n";
        let HandoffLogChange::Update { log_text, .. } = prepare_handoff_log_change(log, 3, "d", "alpha", Some("사유"), VERIFY_LINE).unwrap() else { panic!() };
        assert!(!log_text.replace("\r\n", "").contains('\n'), "맨 LF 가 섞이지 않는다: {log_text:?}");
        assert_eq!(log_text.matches("\r\n").count(), 8);
        assert!(log_text.contains(&format!("{VERIFY_LINE}\r\n{DIRTY_ACK_ENTRY_LABEL}: 사유\r\n- 회귀/incident: 없음\r\n")));
    }

    #[test]
    fn prepare_warns_and_appends_when_ambiguous() {
        let two_blocks = "## [2026-08-01] handoff | PM 3차 (task:alpha) → 다음 PM 세션\n- 이 세션 기록 entries: a\n- 이 세션 기록 entries: b\n";
        let HandoffLogChange::Append { warning, .. } = prepare_handoff_log_change(two_blocks, 3, "d", "alpha", None, VERIFY_LINE).unwrap() else { panic!() };
        assert_eq!(warning.as_deref(), Some("같은-세션 판정 실패 — 기존 handoff의 '이 세션 기록 entries' 구획 경계가 모호함(marker 2개); 보수적으로 새 entry를 append합니다 (이중 기록 가능)."));
        let odd_date = "## [2026-8-5] handoff | PM 3차 (task:alpha) → 다음 PM 세션\n";
        let HandoffLogChange::Append { warning, .. } = prepare_handoff_log_change(odd_date, 3, "d", "alpha", None, VERIFY_LINE).unwrap() else { panic!() };
        assert_eq!(warning.as_deref(), Some(WARNING_HEADER_PARSE));
        // 다른 task 의 같은 차수와 넘치는 차수는 경고 없이 덧붙인다(같음 비교는 넘침을 "다름" 으로 본다).
        let other = "## [2026-08-01] handoff | PM 3차 (task:beta) → 다음 PM 세션\n- 이 세션 기록 entries: a\n## [2026-08-01] handoff | PM 99999999999999999999999차 (task:alpha) → 다음 PM 세션\n";
        let HandoffLogChange::Append { warning, .. } = prepare_handoff_log_change(other, 3, "d", "alpha", None, VERIFY_LINE).unwrap() else { panic!() };
        assert_eq!(warning, None);
        assert_eq!(log_entry_count(other), 2);
        assert_eq!(force_handoff_entry_note("work/a_1"), "커밋 안 한 변경 있음, 슬롯 유지: work/a_1");
        assert_eq!(build_dirty_ack_note("a\nb", 3, false), "a b (미커밋 3건 — `--ack-dirty` override).");
        assert_eq!(build_dirty_ack_note("", 2, true), "사용자 명시 핸드오프 호환 신호 — dirty 2건 잔존 (`--auto-trigger`·차단하지 않음).");
    }
}
