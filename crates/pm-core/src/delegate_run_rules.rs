//! 위임 실행 규칙 가운데 순수 판정 (Python `domain/delegate_run_rules.py` 의 R4-01 몫): 역할·티어 목록, 안내 글, raw 기록 칸
//! 이름, 계약 경로 손 검사, `--attach-raw` 첨부 고르기와 자르기, 세션 재사용 후보와 사유, 이어받는 turn 의 차이 문단.
//!
//! 하네스별 실행 표, 실패 분류 글, 환경 허용 목록, 위임 스위치 판정은 R4-06 이 더했다(실행 결과 칸은 Rust 에서 구조체 필드다). Python 판과 다르게 가는 곳: 옛 머리
//! `# external_review raw 출력 (감사)` 를 떼지 않음(D1), `reply_extracted` 가 `true` 가 아닌 행은 재사용 후보가 아님(D2),
//! `rc` 는 정수 0 만(D3), 글이 아닌 `started_at` 은 빈 글로 정렬하고 글이 아닌 `id` 는 JSON 표기(D4).

use crate::delegate_errors::DelegateError;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};

/// `TIER_CHOICES`.
pub const TIER_CHOICES: [&str; 2] = ["normal", "hard"];
/// `WRITE_ROLES` — 저장소 파일을 쓰는 역할(정렬 순서).
pub const WRITE_ROLES: [&str; 2] = ["architect", "developer"];
/// `READ_ROLES` — 저장소를 읽기만 하는 역할(정렬 순서).
pub const READ_ROLES: [&str; 2] = ["code-reviewer", "researcher"];
/// `RESUME_MUTATING_ROLES` — 세션 불일치 뒤 다시 실행하면 라운드 파일을 하나 더 쓰는 역할(네 역할 모두, 정렬 순서).
pub const RESUME_MUTATING_ROLES: [&str; 4] = ["architect", "code-reviewer", "developer", "researcher"];
/// `DELEGATE_ENABLED_KEY` — 위임 스위치 설정 키.
pub const DELEGATE_ENABLED_KEY: &str = "delegate.enabled";

/// `NO_SILENT_SUBSTITUTE_NOTE` — 위임 채널 실패 안내의 공통 꼬리.
pub const NO_SILENT_SUBSTITUTE_NOTE: &str = "  재위임은 명시 재호출만 — 이 호출은 설정된 대체 하네스·모델 밖의 다른 하네스/모델로 자동 대체하지 않습니다. 현 세션의 native 모델이 대신 수행하지 마세요(실패는 raw 출력 기록에 남습니다: `pm_delegate.py raw --limit 5`).";

/// `DELEGATE_TIMEOUT_KEY`·`DELEGATE_IDLE_TIMEOUT_KEY` — 하네스 공통 옛 시간 키(R4-01 PM 결정으로 유지). 하네스별 키가 이긴다.
pub const DELEGATE_TIMEOUT_KEY: &str = "delegate.timeout";
pub const DELEGATE_IDLE_TIMEOUT_KEY: &str = "delegate.idle_timeout";

/// 대체 하네스로 넘어가는 인프라 실패 클래스 글(안내와 raw 기록에 그대로 실린다).
pub const FAILURE_CLASS_LAUNCH: &str = "스폰 실패/바이너리 부재";
pub const FAILURE_CLASS_TIMEOUT: &str = "타임아웃";
pub const FAILURE_CLASS_STALL: &str = "첫-이벤트 stall(재시도 소진)";
pub const FAILURE_CLASS_QUOTA: &str = "한도/레이트리밋";
pub const FAILURE_CLASS_AUTH: &str = "인증 실패";
/// opencode 첫 이벤트 stall 을 stderr 에 찍는 엔진 표시(분류의 보조 신호).
pub const OPENCODE_STALL_MARKER: &str = "[opencode 첫-이벤트 stall:";

/// 읽기 역할 격리 폴더 — opencode 는 임시 뿌리 아래 `opencode/` 에 만들고 그 안 `opencode/` 를 쓰기 자리로 준다.
pub const OPENCODE_READ_TMP_PARENT: &str = "opencode";
pub const OPENCODE_ALLOWED_TMP_COMPONENT: &str = "opencode";
/// 격리 폴더 이름 접두와 16진 꼬리 길이(유일성은 배타 만들기가 맡는다).
pub const READ_TMP_PREFIX: &str = "pm_delegate_read_";
pub const READ_TMP_SUFFIX_HEX: usize = 12;
/// 정리가 끝내 실패해 잔재가 남은 시도의 종료 코드(rc 0 일 때만 바꾼다. 대체 하네스 대상이 아니다).
pub const READ_TMP_RESIDUE_RC: i32 = 1;

/// 하네스별 읽기 역할 실행 표(설치본 실측). 하네스 이름은 `conf_schema::HARNESS_CHOICES` 와 같다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadTmpHarness {
    /// 임시 뿌리 아래 하네스 전용 부모(`_READ_TMP_PARENT_COMPONENT_BY_HARNESS`).
    pub parent_component: Option<&'static str>,
    /// argv 권한 연결 수단(`_READ_TMP_ARGV_MODE_BY_HARNESS`): `workspace-add-dir`·`add-dir`·`role-agent`.
    pub argv_mode: &'static str,
    /// 격리 폴더 안 쓰기 하위 폴더(`_READ_TMP_WRITABLE_COMPONENT_BY_HARNESS`).
    pub writable_component: Option<&'static str>,
    /// `TMP`·`TEMP` 가 쓰기 하위 폴더를 가리키는가(`_READ_TMP_TMP_TEMP_USE_WRITABLE_PATH_BY_HARNESS`).
    pub tmp_temp_use_writable_path: bool,
    /// 실행 root(`-C`)를 격리 폴더로 다시 잡는가(`_READ_TMP_RETARGET_EXEC_ROOT_BY_HARNESS`).
    pub retarget_exec_root: bool,
}

pub const READ_TMP_ARGV_MODE_WORKSPACE_ADD_DIR: &str = "workspace-add-dir";
pub const READ_TMP_ARGV_MODE_ADD_DIR: &str = "add-dir";
pub const READ_TMP_ARGV_MODE_ROLE_AGENT: &str = "role-agent";

pub const READ_TMP_BY_HARNESS: [(&str, ReadTmpHarness); 3] = [
    (
        "codex",
        ReadTmpHarness {
            parent_component: None,
            argv_mode: READ_TMP_ARGV_MODE_WORKSPACE_ADD_DIR,
            writable_component: None,
            tmp_temp_use_writable_path: false,
            retarget_exec_root: true,
        },
    ),
    (
        "claude",
        ReadTmpHarness {
            parent_component: None,
            argv_mode: READ_TMP_ARGV_MODE_ADD_DIR,
            writable_component: None,
            tmp_temp_use_writable_path: false,
            retarget_exec_root: false,
        },
    ),
    (
        "opencode",
        ReadTmpHarness {
            parent_component: Some(OPENCODE_READ_TMP_PARENT),
            argv_mode: READ_TMP_ARGV_MODE_ROLE_AGENT,
            writable_component: Some(OPENCODE_ALLOWED_TMP_COMPONENT),
            tmp_temp_use_writable_path: true,
            retarget_exec_root: false,
        },
    ),
];

/// 하네스의 읽기 역할 실행 표. 모르는 하네스는 None(부르는 쪽이 `validate_harness` 를 먼저 지났다).
pub fn read_tmp_harness(harness: &str) -> Option<ReadTmpHarness> {
    READ_TMP_BY_HARNESS.iter().find(|(name, _)| *name == harness).map(|(_, row)| *row)
}

/// 자식 환경 허용 목록 — 기본 7키, Windows 13키, 이름 접두, 플랫폼 필수 키, 임시 폴더 키(우선 차례).
pub const ENV_ALLOWLIST_BASE: [&str; 7] = ["PATH", "HOME", "LANG", "TERM", "USER", "LOGNAME", "TMPDIR"];
pub const ENV_ALLOWLIST_WINDOWS: [&str; 13] = [
    "TEMP", "TMP", "SystemRoot", "SystemDrive", "windir", "ComSpec", "PATHEXT", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "APPDATA",
    "LOCALAPPDATA", "USERNAME",
];
pub const ENV_ALLOWLIST_PREFIXES: [&str; 1] = ["LC_"];
pub const REQUIRED_CHILD_ENV_KEYS_POSIX: [&str; 1] = ["PATH"];
pub const REQUIRED_CHILD_ENV_KEYS_WINDOWS: [&str; 3] = ["PATH", "SystemRoot", "ComSpec"];
pub const TEMP_ENV_KEYS_POSIX: [&str; 1] = ["TMPDIR"];
pub const TEMP_ENV_KEYS_WINDOWS: [&str; 2] = ["TEMP", "TMP"];
/// 하네스별 인증·설정 위치 키(부모에 있을 때만 넘긴다).
pub const HARNESS_AUTH_ENV: [(&str, &[&str]); 3] = [
    ("codex", &["CODEX_HOME", "OPENAI_API_KEY"]),
    ("claude", &["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR"]),
    ("opencode", &["OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME"]),
];

/// `--attach-raw` 로 확정한 마감 기록 행 id 와 그 실행의 최종 회신 원문.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachedRaw {
    pub record_id: String,
    pub reply: String,
}

/// `delegate.enabled` 판정(Python `delegate_config._is_enabled`) — 앞뒤 공백을 떼고 소문자로 본다. 없음·빈 값은 켜짐,
/// `conf_schema::DELEGATE_ENABLED_VALUES` 는 켜짐, `DELEGATE_DISABLED_VALUES` 는 꺼짐, 그 밖은 오류(D2, PM 판단 2). 위임 실행과
/// 채널 가드가 이 함수 하나를 부른다.
pub fn delegate_enabled(conf: &[(String, String)]) -> Result<bool, DelegateError> {
    let raw = conf.iter().rev().find(|(key, _)| key == DELEGATE_ENABLED_KEY).map_or("", |(_, value)| value.as_str());
    let normalized = py_strip(raw).to_lowercase();
    if normalized.is_empty() || crate::conf_schema::DELEGATE_ENABLED_VALUES.contains(&normalized.as_str()) {
        return Ok(true);
    }
    if crate::conf_schema::DELEGATE_DISABLED_VALUES.contains(&normalized.as_str()) {
        return Ok(false);
    }
    Err(DelegateError::new(format!(
        "{DELEGATE_ENABLED_KEY} 값을 알 수 없습니다: {} — 켜기 {}, 끄기 {}",
        py_repr_str(raw),
        crate::conf_schema::DELEGATE_ENABLED_VALUES.join("/"),
        crate::conf_schema::DELEGATE_DISABLED_VALUES.join("/")
    )))
}

pub const FRESH_REASON_FIELD: &str = "fresh_reason";
pub const ATTACH_RAW_SECTION_TITLE: &str = "## 직전 검토 보고 원문";
/// `_DELEGATE_RAW_STDOUT_MARKER` — 위임 감사 raw 의 stdout 절 경계.
pub const DELEGATE_RAW_STDOUT_MARKER: &str = "\n## stdout\n";
const DELEGATE_RAW_STDERR_MARKER: &str = "\n\n## stderr\n";
const ADDITIONAL_REVIEWER_STDERR_MARKER: &str = "\n[stderr]\n";
/// 추가 리뷰어 감사 raw 의 머리(옛 머리 `# external_review raw 출력 (감사)` 는 받지 않는다, D1).
const ADDITIONAL_REVIEWER_RAW_HEADER: &str = "# additional_reviewer raw 출력 (감사)\n";
const RAW_HEADER_LINE_PREFIX: &str = "#";

pub const RESUME_TICKET_PREFIX: &str = "T-";
pub const DELEGATE_RAW_SURFACE: &str = "delegate";
pub const OPENCODE_TRANSPORT_PROMPT_FIELD: &str = "transport_prompt_path";
pub const RESUME_REQUIRED_RC: i128 = 0;
pub const RESUME_FIELD_SESSION_ID: &str = "session_id";
pub const RESUME_FIELD_MUST_FIX: &str = "must_fix_items";
pub const RESUME_FIELD_BASE_REV: &str = "base_rev";
pub const RESUME_FIELD_USAGE: &str = "usage";
pub const RESUME_FIELD_TICKET: &str = "ticket";
pub const RESUME_FIELD_RESUME_FROM: &str = "resume_from_session_id";
pub const RESUME_FIELD_RESUME_MATCHED: &str = "resume_matched";
pub const RESUME_FIELD_RUN_ID: &str = "run_id";
pub const RESUME_FIELD_TICKET_COPY: &str = "copy";
pub const RESUME_FIELD_REPLY_EXTRACTED: &str = "reply_extracted";
pub const RESUME_ATTEMPT: &str = "resume";
pub const RESUME_FRESH_FALLBACK_ATTEMPT: &str = "fresh-after-resume-mismatch";

/// 기록 행의 칸 이름 가운데 위 상수에 없는 것.
const RECORD_FIELD_ID: &str = "id";
const RECORD_FIELD_FINISHED_AT: &str = "finished_at";
const RECORD_FIELD_STARTED_AT: &str = "started_at";
const RECORD_FIELD_SURFACE: &str = "surface";
const RECORD_FIELD_ROLE: &str = "role";
const RECORD_FIELD_HARNESS: &str = "harness";
const RECORD_FIELD_RC: &str = "rc";

const ARCHITECT_TEST_ID_PREFIX: &str = "AT-";
const ARCHITECT_TEST_ID_MIN_DIGITS: usize = 3;

/// `_ARCHITECT_TEST_ID_RE.fullmatch` — `AT-` 와 ASCII 숫자 셋 이상.
pub fn is_architect_test_id(text: &str) -> bool {
    text.strip_prefix(ARCHITECT_TEST_ID_PREFIX)
        .is_some_and(|digits| digits.len() >= ARCHITECT_TEST_ID_MIN_DIGITS && digits.bytes().all(|b| b.is_ascii_digit()))
}

// ── 계약 경로 손 검사 (설계 4.2절: `_CONTRACT_TARGET_RE`, `_CONTRACT_REPO_PATH_RE` 의 둘러보기를 손으로) ──

/// 뒤 경계의 조사 16개(정규식 갈래 순서).
const PARTICLES: [&str; 16] = ["에서", "에는", "에도", "에게", "으로", "에", "은", "는", "이", "가", "을", "를", "와", "과", "의", "로"];
/// 대상 쪽 구분 글자.
const TARGET_PUNCTUATION: &str = ",;:!?…·，。)]}>'\"`";
/// 저장소 경로 쪽 구분 글자(대상 쪽에 `.` 를 더함).
const REPO_PUNCTUATION: &str = ",.;:!?…·，。)]}>'\"`";
const PATH_CONTINUATION: &str = "::";

/// 대상 경로 글자 `[A-Za-z0-9_./\\-]`.
fn is_target_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '\\' | '-')
}

/// 저장소 경로 마디 글자 `[A-Za-z0-9_.-]`.
fn is_segment_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// 뒤 보기 집합 `[A-Za-z0-9_./\\-]`(마디 글자와 `/`, `\`).
fn is_lookbehind_char(c: char) -> bool {
    is_segment_char(c) || matches!(c, '/' | '\\')
}

/// 글자 열과 각 글자의 바이트 위치(끝 위치 하나를 더함).
struct Chars<'a> {
    text: &'a str,
    chars: Vec<char>,
    offsets: Vec<usize>,
}

impl<'a> Chars<'a> {
    fn new(text: &'a str) -> Self {
        let (offsets, chars): (Vec<usize>, Vec<char>) = text.char_indices().unzip();
        let mut offsets = offsets;
        offsets.push(text.len());
        Chars { text, chars, offsets }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    /// 글자 위치 `index` 부터의 글.
    fn rest(&self, index: usize) -> &'a str {
        &self.text[self.offsets[index]..]
    }

    /// 글자 위치 `start..end` 의 글.
    fn slice(&self, start: usize, end: usize) -> &'a str {
        &self.text[self.offsets[start]..self.offsets[end]]
    }

    /// 글자 위치 `index` 가 끝이거나 구분 글자이거나 공백(regex crate `\s`, 공통 규칙)인가.
    fn end_or_class(&self, index: usize, punctuation: &str) -> bool {
        self.chars.get(index).is_none_or(|c| punctuation.contains(*c) || c.is_whitespace())
    }

    /// 뒤 조건 `follow_ok` — `::`, 조사 뒤 끝·구분 글자·공백, 또는 끝·구분 글자·공백.
    fn follow_ok(&self, index: usize, punctuation: &str) -> bool {
        let rest = self.rest(index);
        if rest.starts_with(PATH_CONTINUATION) {
            return true;
        }
        PARTICLES
            .iter()
            .any(|particle| rest.starts_with(particle) && self.end_or_class(index + particle.chars().count(), punctuation))
            || self.end_or_class(index, punctuation)
    }
}

/// `_CONTRACT_TARGET_RE.match(token).group("path")` — 계약 대상 첫 토큰의 경로 글자. 시작 후보는 드라이브 문자 뒤, 그다음 맨
/// 앞이다. 경로 글자를 최대로 읽고 끝을 줄여 가며 뒤 조건을 처음 만족하는 끝을 고른다.
pub fn contract_target_path(token: &str) -> Option<&str> {
    let text = Chars::new(token);
    let drive = text.len() >= 2 && text.chars[0].is_ascii_alphabetic() && text.chars[1] == ':';
    let starts: &[usize] = if drive { &[2, 0] } else { &[0] };
    for &start in starts {
        let mut end = start;
        while end < text.len() && is_target_char(text.chars[end]) {
            end += 1;
        }
        if let Some(hit) = (start + 1..=end).rev().find(|candidate| text.follow_ok(*candidate, TARGET_PUNCTUATION)) {
            return Some(text.slice(0, hit));
        }
    }
    None
}

/// `[m.group("path") for m in _CONTRACT_REPO_PATH_RE.finditer(text)]` — 계약 산문의 경로 모양 낱말(나온 순서, 겹침 그대로).
pub fn contract_repo_paths(text: &str) -> Vec<&str> {
    let chars = Chars::new(text);
    let count = chars.len();
    let mut found = Vec::new();
    let mut index = 0;
    while index < count {
        let starts_here = is_segment_char(chars.chars[index]) && (index == 0 || !is_lookbehind_char(chars.chars[index - 1]));
        if starts_here {
            let mut end = index;
            let mut ends = Vec::new();
            while end < count && is_segment_char(chars.chars[end]) {
                end += 1;
                ends.push(end);
            }
            while end + 1 < count && chars.chars[end] == '/' && is_segment_char(chars.chars[end + 1]) {
                end += 1;
                while end < count && is_segment_char(chars.chars[end]) {
                    end += 1;
                    ends.push(end);
                }
            }
            if let Some(&hit) = ends.iter().rev().find(|candidate| chars.follow_ok(**candidate, REPO_PUNCTUATION)) {
                found.push(chars.slice(index, hit));
                index = hit;
                continue;
            }
        }
        index += 1;
    }
    found
}

// ── raw 첨부 ──

/// 기록 행의 글 칸(글이 아니거나 없으면 None).
fn text_field<'a>(row: &'a JValue, key: &str) -> Option<&'a str> {
    row.get(key).and_then(JValue::as_str)
}

/// 정렬 키 `started_at` — 글이 아니거나 없으면 빈 글(D4).
fn started_at(row: &JValue) -> &str {
    text_field(row, RECORD_FIELD_STARTED_AT).unwrap_or("")
}

/// Python `max(rows, key=started_at)` — 같은 키에서는 앞 행.
fn latest<'a>(rows: impl IntoIterator<Item = &'a JValue>) -> Option<&'a JValue> {
    rows.into_iter().fold(None, |best: Option<&JValue>, row| match best {
        Some(current) if started_at(row) <= started_at(current) => Some(current),
        _ => Some(row),
    })
}

/// 마감 행인가(`finished_at` 이 있고 null 이 아님).
fn is_finished(row: &JValue) -> bool {
    !matches!(row.get(RECORD_FIELD_FINISHED_AT), None | Some(JValue::Null))
}

/// `select_attached_raw_record` — `--attach-raw` 지시자의 마감 기록 행. 티켓 표기면 그 티켓의 `started_at` 최신 마감 행, 아니면
/// id 가 같은 첫 행. 객체가 아닌 행은 건너뛴다.
pub fn select_attached_raw_record<'a>(rows: &'a [JValue], selector: &str) -> Result<&'a JValue, DelegateError> {
    let objects = || rows.iter().filter(|row| matches!(row, JValue::Obj(_)));
    if selector.starts_with(RESUME_TICKET_PREFIX) {
        let matching: Vec<&JValue> = objects().filter(|row| text_field(row, RESUME_FIELD_TICKET) == Some(selector)).collect();
        return match latest(matching.iter().copied().filter(|row| is_finished(row))) {
            Some(row) => Ok(row),
            None => {
                let detail = if matching.is_empty() { "(티켓 기록 미존재)" } else { "(해당 티켓 레코드는 모두 미마감)" };
                Err(DelegateError::new(format!("--attach-raw {}의 완료 레코드가 없음 {detail}", py_repr_str(selector))))
            }
        };
    }
    let Some(record) = objects().find(|row| text_field(row, RECORD_FIELD_ID) == Some(selector)) else {
        return Err(DelegateError::new(format!("--attach-raw 레코드 미발견: {selector}")));
    };
    if !is_finished(record) {
        return Err(DelegateError::new(format!("--attach-raw 레코드가 미마감이라 첨부할 수 없음: {selector}")));
    }
    Ok(record)
}

/// `_delegate_raw_stdout(content, raw_path)` — 위임 감사 raw 의 stdout 원문(첫 stdout 경계 뒤, 마지막 stderr 경계 앞).
/// `raw_path` 는 부르는 쪽의 표시 글(Python `str(Path)`).
pub fn delegate_raw_stdout<'a>(content: &'a str, raw_path: &str) -> Result<&'a str, DelegateError> {
    let Some((_, remainder)) = content.split_once(DELEGATE_RAW_STDOUT_MARKER) else {
        return Err(DelegateError::new(format!("첨부 raw의 stdout 절이 없음: {raw_path}")));
    };
    match remainder.rsplit_once(DELEGATE_RAW_STDERR_MARKER) {
        Some((stdout, _)) => Ok(stdout),
        None => Err(DelegateError::new(format!("첨부 raw의 stderr 경계가 없음: {raw_path}"))),
    }
}

/// `_additional_reviewer_raw_answer` — 추가 리뷰어 감사 raw 의 머리(`#` 줄들과 뒤 빈 줄 하나)와 마지막 stderr 꼬리를 뗀 원문.
pub fn additional_reviewer_raw_answer(content: &str) -> String {
    let mut body = content;
    if content.starts_with(ADDITIONAL_REVIEWER_RAW_HEADER) {
        let lines = py_splitlines(content, true);
        let mut index = 0;
        while index < lines.len() && lines[index].starts_with(RAW_HEADER_LINE_PREFIX) {
            index += 1;
        }
        if index < lines.len() && py_strip(lines[index]).is_empty() {
            index += 1;
        }
        let skipped: usize = lines[..index].iter().map(|line| line.len()).sum();
        body = &content[skipped..];
    }
    body.rsplit_once(ADDITIONAL_REVIEWER_STDERR_MARKER).map_or(body, |(answer, _)| answer).to_string()
}

// ── 세션 재사용 ──

/// `_resume_selector_matches` — 티켓 표기면 기록의 ticket, 아니면 id 가 같은가.
fn resume_selector_matches(row: &JValue, selector: &str) -> bool {
    let field = if selector.starts_with(RESUME_TICKET_PREFIX) { RESUME_FIELD_TICKET } else { RECORD_FIELD_ID };
    text_field(row, field) == Some(selector)
}

/// `_resume_candidate_is_reusable` — 세션 id 가 있고, 유효 회신이 확인됐고(D2), 세션 불일치 라운드가 아닌가.
fn resume_candidate_is_reusable(row: &JValue) -> bool {
    text_field(row, RESUME_FIELD_SESSION_ID).is_some_and(|session| !py_strip(session).is_empty())
        && reply_extracted(row)
        && !resume_mismatched(row)
}

fn reply_extracted(row: &JValue) -> bool {
    matches!(row.get(RESUME_FIELD_REPLY_EXTRACTED), Some(JValue::Bool(true)))
}

fn resume_mismatched(row: &JValue) -> bool {
    matches!(row.get(RESUME_FIELD_RESUME_MATCHED), Some(JValue::Bool(false)))
}

/// `_resume_row_matches` — 위임 기록이고 역할·하네스가 같고 rc 가 정수 0(D3)이고 지시자에 맞는가.
fn resume_row_matches(row: &JValue, selector: &str, role: &str, harness: &str) -> bool {
    matches!(row, JValue::Obj(_))
        && text_field(row, RECORD_FIELD_SURFACE) == Some(DELEGATE_RAW_SURFACE)
        && text_field(row, RECORD_FIELD_ROLE) == Some(role)
        && text_field(row, RECORD_FIELD_HARNESS) == Some(harness)
        && matches!(row.get(RECORD_FIELD_RC), Some(JValue::Int(rc)) if *rc == RESUME_REQUIRED_RC)
        && resume_selector_matches(row, selector)
}

/// 행 id 의 표시 — 글은 그대로, 없음·그 밖은 JSON 표기(D4).
fn record_id_display(row: &JValue) -> String {
    match row.get(RECORD_FIELD_ID) {
        Some(JValue::Str(text)) => text.clone(),
        Some(other) => dumps(other, JsonLayout::OneLine),
        None => "null".to_string(),
    }
}

/// `resume_unusable_reason` — 지시자에 맞는 행은 있는데 이어받을 수 없는 사유(`started_at` 최신 행 하나). 맞는 행이 모두 쓸 수
/// 있거나 하나도 없으면 None.
pub fn resume_unusable_reason(rows: &[JValue], selector: &str, role: &str, harness: &str) -> Option<String> {
    let row = latest(rows.iter().filter(|row| resume_row_matches(row, selector, role, harness) && !resume_candidate_is_reusable(row)))?;
    let id = record_id_display(row);
    Some(if resume_mismatched(row) {
        format!("레코드 {id} 는 세션 불일치로 끝난 라운드다(resume_matched=false) — 기록된 세션 id 는 남의 세션 것이라 이어받을 수 없음")
    } else if !reply_extracted(row) {
        format!("레코드 {id} 는 유효 회신이 없던 라운드다(reply_extracted=false) — rc 0 은 자식 종료 코드일 뿐이라 성공 후보가 아님")
    } else {
        format!("레코드 {id} 에 세션 id 가 관측되지 않았다(회신 wire 미기록) — 이어받을 세션을 알 수 없음")
    })
}

/// `select_resume_record` — 같은 지시자·역할·하네스의 이어받을 수 있는 성공 행 가운데 `started_at` 최신(같으면 앞 행).
pub fn select_resume_record<'a>(rows: &'a [JValue], selector: &str, role: &str, harness: &str) -> Option<&'a JValue> {
    latest(rows.iter().filter(|row| resume_row_matches(row, selector, role, harness) && resume_candidate_is_reusable(row)))
}

/// `build_resume_change_payload` — 이어받는 turn 에 보낼 바뀐 부분 문단. 빈칸이 아닌 must_fix 항목에 1부터 번호를 붙이고 끝에
/// 호출자 원문을 그대로 싣는다.
pub fn build_resume_change_payload<S: AsRef<str>>(must_fix_items: &[S], base_rev: Option<&str>, task_text: &str) -> String {
    let mut lines: Vec<String> = vec![
        "## 이어지는 라운드 (직전 위임 세션 재사용)".into(),
        "이 세션은 직전 위임 라운드를 이어받는다 — 역할·금지·이미 읽은 파일은 그대로 유효하다.".into(),
        "아래 '직전 라운드 기록'은 raw 출력 기록에 남은 구조화 값이고, 그 뒤 본문은 호출자가 보낸 원문이다.".into(),
        String::new(),
        "### 직전 라운드 기록".into(),
        match base_rev.filter(|rev| !rev.is_empty()) {
            Some(rev) => format!("- 기준 rev: {rev}"),
            None => "- 기준 rev: 기록 없음".into(),
        },
    ];
    let items: Vec<&str> = must_fix_items.iter().map(AsRef::as_ref).filter(|item| !py_strip(item).is_empty()).collect();
    if items.is_empty() {
        lines.push("- must_fix 항목: 기록 없음".into());
    } else {
        lines.push("- must_fix 항목:".into());
        lines.extend(items.iter().enumerate().map(|(index, item)| format!("  {}. {item}", index + 1)));
    }
    lines.extend([String::new(), "### 이번 라운드 입력 (호출자 원문)".into(), String::new(), task_text.to_string()]);
    lines.join("\n")
}

/// `ResumePlan` — `--resume-from` 을 확정한 재사용 한 건: 이어받을 세션 id, 그 기록 행 id(Python `str`), 바뀐 부분 문단, 이어받은
/// 행의 티켓(빈 글은 없음).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumePlan {
    pub session_id: String,
    pub record_id: String,
    pub change_prompt: String,
    pub ticket: Option<String>,
}

// ── 기록 시각 판독 (R4-01 이 넘긴 `_parse_record_timestamp`, R4-10) ──────────────

/// UTC 마이크로초. 순서가 시각 순서다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RecordInstant(pub i64);

const MICROS_PER_SECOND: i64 = 1_000_000;
const SECONDS_PER_DAY: i64 = 86_400;
const MAX_FRACTION_DIGITS: usize = 6;

fn digits(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn instant(year: i32, month: u32, day: u32, clock: (u32, u32, u32), micro: u32, offset_minutes: i32) -> RecordInstant {
    let (hour, minute, second) = clock;
    let days = crate::board_dashboard::days_from_civil(year, month, day);
    let seconds = days * SECONDS_PER_DAY + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second) - i64::from(offset_minutes) * 60;
    RecordInstant(seconds * MICROS_PER_SECOND + i64::from(micro))
}

/// `±HH:MM` 의 분(없으면 0, `Z` 도 0). 그 밖의 꼴은 None.
fn offset_minutes(text: &str) -> Option<i32> {
    if text.is_empty() || text == "Z" {
        return Some(0);
    }
    let (sign, rest) = match text.as_bytes().first() {
        Some(b'+') => (1, &text[1..]),
        Some(b'-') => (-1, &text[1..]),
        _ => return None,
    };
    let (hours, minutes) = rest.split_once(':')?;
    if hours.len() != 2 || minutes.len() != 2 {
        return None;
    }
    let (hours, minutes) = (digits(hours)?, digits(minutes)?);
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * i32::try_from(hours * 60 + minutes).ok()?)
}

/// 기록 시각 글 → 시각. 받는 꼴은 엔진이 쓰는 꼴과 git `%cI` 다: `YYYY-MM-DDTHH:MM:SS[.f{1..6}]` 뒤 `Z`·`±HH:MM`·없음(없음은
/// UTC). 그 밖(날짜만, 주 표기, 소수 7자리, `+0900`, `+09`, 쉼표 소수)은 None(R4-01 PM 판단 7, R4-10 D11).
pub fn parse_record_timestamp(text: &str) -> Option<RecordInstant> {
    if !text.is_ascii() || text.len() < 19 {
        return None;
    }
    let (date, rest) = text.split_at(10);
    let date_parts: Vec<&str> = date.split('-').collect();
    let [year, month, day] = date_parts.as_slice() else { return None };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let (year, month, day) = (i32::try_from(digits(year)?).ok()?, digits(month)?, digits(day)?);
    if year < 1 || !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    let rest = rest.strip_prefix('T')?;
    if rest.len() < 8 {
        return None;
    }
    let (clock, rest) = rest.split_at(8);
    let clock_parts: Vec<&str> = clock.split(':').collect();
    let [hour, minute, second] = clock_parts.as_slice() else { return None };
    if hour.len() != 2 || minute.len() != 2 || second.len() != 2 {
        return None;
    }
    let (hour, minute, second) = (digits(hour)?, digits(minute)?, digits(second)?);
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let (micro, zone) = match rest.strip_prefix('.') {
        Some(fraction_and_zone) => {
            let width = fraction_and_zone.bytes().take_while(u8::is_ascii_digit).count();
            if width == 0 || width > MAX_FRACTION_DIGITS {
                return None;
            }
            let (fraction, zone) = fraction_and_zone.split_at(width);
            let scale = 10u32.pow(u32::try_from(MAX_FRACTION_DIGITS - width).ok()?);
            (digits(fraction)? * scale, zone)
        }
        None => (0, rest),
    };
    let offset = offset_minutes(zone)?;
    Some(instant(year, month, day, (hour, minute, second), micro, offset))
}

/// YAML 시각 값(`completed_at` 이 따옴표 없는 시각일 때) → 시각. 시간대 없음은 UTC 로 읽는다.
pub fn record_instant_from_yaml(value: &pm_pycompat::pyyaml::DateTime) -> RecordInstant {
    instant(
        value.year,
        value.month,
        value.day,
        (value.hour, value.minute, value.second),
        value.microsecond,
        value.tz_offset_minutes.unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conf_schema::ROLE_CHOICES;

    /// R4-10 D11: 받는 꼴은 엔진이 쓰는 꼴과 git `%cI` 뿐이고, `+09:00` 은 UTC 로 옮겨 순서를 정한다.
    #[test]
    fn record_timestamp_accepts_engine_and_git_forms_only() {
        let base = parse_record_timestamp("2026-12-10T10:00:00+00:00").unwrap();
        assert_eq!(parse_record_timestamp("2026-12-10T10:00:00Z"), Some(base));
        assert_eq!(parse_record_timestamp("2026-12-10T10:00:00"), Some(base));
        assert_eq!(parse_record_timestamp("2026-12-10T19:00:00+09:00"), Some(base));
        assert_eq!(parse_record_timestamp("2026-12-10T05:30:00-04:30"), Some(base));
        assert_eq!(parse_record_timestamp("2026-12-10T10:00:00.5+00:00"), Some(RecordInstant(base.0 + 500_000)));
        assert_eq!(parse_record_timestamp("2026-12-10T10:00:00.123456Z"), Some(RecordInstant(base.0 + 123_456)));
        assert!(parse_record_timestamp("2026-12-10T10:00:00.000001Z").unwrap() > base);
        assert!(parse_record_timestamp("2026-12-10T10:00:00+09:00").unwrap() < base);
        assert_eq!(parse_record_timestamp("1970-01-01T00:00:01Z"), Some(RecordInstant(1_000_000)));
        for rejected in [
            "2026-12-10", "2026-W50-4", "2026-12-10T10:00:00.1234567+00:00", "2026-12-10T10:00:00+0900", "2026-12-10T10:00:00+09",
            "2026-12-10T10:00:00,5", "2026-12-10 10:00:00", "2026-02-30T10:00:00", "2026-12-10T24:00:00", "2026-12-10T10:00",
            "2026-12-10T10:00:00+24:00", "", "garbage", "２026-12-10T10:00:00", "2026-12-10T10:00:00.", "2026-12-10T10:00:00Zx",
        ] {
            assert_eq!(parse_record_timestamp(rejected), None, "{rejected}");
        }
        assert!(parse_record_timestamp("2024-02-29T00:00:00").is_some() && parse_record_timestamp("2025-02-29T00:00:00").is_none());
        let yaml = pm_pycompat::pyyaml::DateTime {
            year: 2026, month: 12, day: 10, hour: 19, minute: 0, second: 0, microsecond: 0, tz_offset_minutes: Some(540),
        };
        assert_eq!(record_instant_from_yaml(&yaml), base);
        assert_eq!(record_instant_from_yaml(&pm_pycompat::pyyaml::DateTime { hour: 10, tz_offset_minutes: None, ..yaml }), base);
    }
    use std::collections::BTreeSet;

    const TICKET_ID: &str = "T-0777";
    const SESSION_ID: &str = "11111111-2222-4333-8444-555555555555";
    const ROLE: &str = "code-reviewer";
    const HARNESS: &str = "claude";

    fn text(value: &str) -> JValue {
        JValue::Str(value.to_string())
    }

    /// Python 시험의 `_candidate(**overrides)`. 값이 None 인 칸은 지운다(칸 없음).
    fn candidate(overrides: &[(&str, Option<JValue>)]) -> JValue {
        let mut fields: Vec<(String, JValue)> = vec![
            ("id".into(), text("rec-1")),
            ("surface".into(), text("delegate")),
            ("role".into(), text(ROLE)),
            ("rc".into(), JValue::Int(0)),
            ("harness".into(), text(HARNESS)),
            ("ticket".into(), text(TICKET_ID)),
            ("started_at".into(), text("2026-08-08T10:00:00+00:00")),
            ("session_id".into(), text(SESSION_ID)),
            ("reply_extracted".into(), JValue::Bool(true)),
        ];
        for (key, value) in overrides {
            fields.retain(|(name, _)| name != key);
            if let Some(value) = value {
                fields.push((key.to_string(), value.clone()));
            }
        }
        JValue::Obj(fields)
    }

    fn id_started(id: &str, started: &str) -> [(&'static str, Option<JValue>); 2] {
        [("id", Some(text(id))), ("started_at", Some(text(started)))]
    }

    fn picked<'a>(rows: &'a [JValue], selector: &str) -> Option<&'a str> {
        select_resume_record(rows, selector, ROLE, HARNESS).map(|row| row.get("id").and_then(JValue::as_str).unwrap())
    }

    /// Python `test_candidate_selection_is_deterministic_latest_success`.
    #[test]
    fn resume_picks_latest_success_in_any_order() {
        let mut rows = vec![
            candidate(&id_started("old", "2026-08-08T09:00:00+00:00")),
            candidate(&id_started("newest", "2026-08-08T11:00:00+00:00")),
            candidate(&id_started("middle", "2026-08-08T10:30:00+00:00")),
        ];
        assert_eq!(picked(&rows, TICKET_ID), Some("newest"));
        rows.reverse();
        assert_eq!(picked(&rows, TICKET_ID), Some("newest"));
    }

    /// Python `test_candidate_selection_excludes_other_records`.
    #[test]
    fn resume_skips_other_role_harness_rc_surface_ticket() {
        let newest = "2026-08-08T23:00:00+00:00";
        let excluded: [(&str, Option<JValue>); 6] = [
            ("role", Some(text("developer"))),
            ("harness", Some(text("codex"))),
            ("rc", Some(JValue::Int(1))),
            ("rc", Some(JValue::Null)),
            ("surface", Some(text("additional-reviewer"))),
            ("ticket", Some(text("T-0001"))),
        ];
        for (key, value) in excluded {
            let rows = [candidate(&[("id", Some(text("keeper")))]), candidate(&[("id", Some(text("x"))), ("started_at", Some(text(newest))), (key, value.clone())])];
            assert_eq!(picked(&rows, TICKET_ID), Some("keeper"), "{key}={value:?}");
        }
        assert_eq!(picked(&[candidate(&[("role", Some(text("developer")))])], TICKET_ID), None);
        assert_eq!(picked(&[candidate(&[("harness", Some(text("codex")))])], TICKET_ID), None);
    }

    /// Python `test_record_id_selector_is_exact_match`.
    #[test]
    fn resume_record_id_selector_is_exact() {
        let rows = [candidate(&[("id", Some(text("rec-a"))), ("ticket", Some(JValue::Null))]), candidate(&[("id", Some(text("rec-b"))), ("ticket", Some(JValue::Null))])];
        assert_eq!(picked(&rows, "rec-b"), Some("rec-b"));
        assert_eq!(picked(&rows, "rec-zzz"), None);
    }

    /// Python `test_candidate_selection_excludes_unusable_records`(4사례).
    #[test]
    fn resume_skips_unusable_newest_and_keeps_older() {
        let broken: [(&str, Option<JValue>); 4] =
            [("session_id", Some(JValue::Null)), ("session_id", Some(text(""))), ("session_id", Some(text("   "))), ("resume_matched", Some(JValue::Bool(false)))];
        for (key, value) in broken {
            let newest = candidate(&[("id", Some(text("unusable"))), ("started_at", Some(text("2026-08-08T23:00:00+00:00"))), (key, value.clone())]);
            let keeper = candidate(&id_started("keeper", "2026-08-08T10:00:00+00:00"));
            assert_eq!(picked(&[keeper.clone(), newest.clone()], TICKET_ID), Some("keeper"), "{key}");
            assert_eq!(picked(&[newest.clone(), keeper], TICKET_ID), Some("keeper"), "{key}");
            assert_eq!(picked(&[newest], TICKET_ID), None, "{key}");
        }
    }

    /// Python `test_reply_extraction_failure_is_not_a_success_candidate`.
    #[test]
    fn resume_skips_reply_not_extracted() {
        let newest = candidate(&[("id", Some(text("no-reply"))), ("started_at", Some(text("2026-08-08T23:00:00+00:00"))), ("reply_extracted", Some(JValue::Bool(false)))]);
        let keeper = candidate(&id_started("keeper", "2026-08-08T10:00:00+00:00"));
        assert_eq!(picked(&[keeper, newest.clone()], TICKET_ID), Some("keeper"));
        assert_eq!(picked(&[newest], TICKET_ID), None);
    }

    /// Python `test_unusable_record_gets_its_own_reason_not_retention`(3사례).
    #[test]
    fn resume_unusable_reason_names_the_record() {
        let cases: [(&str, JValue, &str); 3] = [
            ("session_id", JValue::Null, "세션 id 가 관측되지 않았다"),
            ("resume_matched", JValue::Bool(false), "세션 불일치로 끝난 라운드"),
            ("reply_extracted", JValue::Bool(false), "유효 회신이 없던 라운드"),
        ];
        for (key, value, needle) in cases {
            let row = candidate(&[("id", Some(text("rec-x"))), (key, Some(value))]);
            let reason = resume_unusable_reason(&[row], "rec-x", ROLE, HARNESS).unwrap();
            assert!(reason.contains(needle) && reason.contains("rec-x") && !reason.contains("보존 창"), "{reason}");
        }
    }

    /// Python `test_truly_absent_record_keeps_the_retention_reason`.
    #[test]
    fn resume_absent_record_has_no_reason() {
        assert_eq!(resume_unusable_reason(&[candidate(&[("id", Some(text("rec-x")))])], "rec-zzz", ROLE, HARNESS), None);
    }

    /// Python `test_matched_resume_records_stay_candidates`.
    #[test]
    fn resume_matched_true_stays_candidate() {
        let row = candidate(&[("id", Some(text("chained"))), ("resume_matched", Some(JValue::Bool(true))), ("resume_from_session_id", Some(text(SESSION_ID)))]);
        assert_eq!(picked(&[row], TICKET_ID), Some("chained"));
    }

    /// Python `test_no_rerun_class_is_pinned_to_the_engine_classification`.
    #[test]
    fn resume_mutating_roles_are_all_roles() {
        let all: BTreeSet<&str> = ROLE_CHOICES.into_iter().collect();
        assert_eq!(RESUME_MUTATING_ROLES.into_iter().collect::<BTreeSet<_>>(), all);
        assert!(READ_ROLES.iter().all(|role| RESUME_MUTATING_ROLES.contains(role)));
    }

    /// Python `test_pm_delegate.py::test_write_roles_single_source_matches_detector_default` 둘째 단언.
    #[test]
    fn write_and_read_roles_partition_role_choices() {
        let union: BTreeSet<&str> = WRITE_ROLES.into_iter().chain(READ_ROLES).collect();
        assert_eq!(union, ROLE_CHOICES.into_iter().collect::<BTreeSet<_>>());
        assert!(WRITE_ROLES.iter().all(|role| !READ_ROLES.contains(role)));
    }

    /// Python `test_change_payload_consumes_only_structured_fields`.
    #[test]
    fn change_payload_numbers_items_and_ends_with_text() {
        let claim = "**must-fix:** 이 문장은 엔진이 해석하면 안 된다";
        let payload = build_resume_change_payload(&["항목 1", "  ", "항목 2"], Some("rev-1"), claim);
        assert!(payload.contains("1. 항목 1") && payload.contains("2. 항목 2"));
        assert!(payload.ends_with(claim) && payload.contains("rev-1"));
        let none: [&str; 0] = [];
        assert!(build_resume_change_payload(&none, None, "본문").contains("- 기준 rev: 기록 없음"));
        assert!(build_resume_change_payload(&none, Some(""), "본문").contains("- 기준 rev: 기록 없음"));
    }

    /// Python `test_additional_reviewer_raw_answer_accepts_new_and_legacy_header[additional_reviewer]`.
    #[test]
    fn raw_answer_strips_audit_header_and_stderr() {
        let content = "# additional_reviewer raw 출력 (감사)\n# reviewer: claude\n\n판정: 통과\n\n[stderr]\nprogress\n";
        assert_eq!(additional_reviewer_raw_answer(content), "판정: 통과\n");
    }

    /// D1: 옛 머리 `# external_review raw 출력 (감사)` 는 떼지 않는다(stderr 꼬리만 뗀다).
    #[test]
    fn raw_answer_keeps_retired_external_review_header() {
        let content = "# external_review raw 출력 (감사)\n# reviewer: claude\n\n판정: 통과\n\n[stderr]\nprogress\n";
        assert_eq!(additional_reviewer_raw_answer(content), "# external_review raw 출력 (감사)\n# reviewer: claude\n\n판정: 통과\n");
    }

    /// D2: `reply_extracted` 칸이 없는 옛 행은 rc 기준으로 받지 않는다.
    #[test]
    fn resume_requires_reply_extracted_field() {
        let legacy = candidate(&[("id", Some(text("L1"))), ("reply_extracted", None)]);
        assert_eq!(picked(std::slice::from_ref(&legacy), TICKET_ID), None);
        let reason = resume_unusable_reason(&[legacy], TICKET_ID, ROLE, HARNESS).unwrap();
        assert!(reason.starts_with("레코드 L1 는 유효 회신이 없던 라운드다(reply_extracted=false)"), "{reason}");
        // 지금 엔진이 쓰는 행(참·거짓 모두 실림)은 Python 과 같다.
        assert_eq!(picked(&[candidate(&[("id", Some(text("ok")))])], TICKET_ID), Some("ok"));
    }

    /// D3: `rc` 가 `false`·`0.0` 인 행은 정수 0 이 아니라 후보가 아니다.
    #[test]
    fn resume_rc_must_be_integer_zero() {
        for rc in [JValue::Bool(false), JValue::Float(0.0)] {
            assert_eq!(picked(&[candidate(&[("rc", Some(rc.clone()))])], TICKET_ID), None, "{rc:?}");
        }
        assert_eq!(picked(&[candidate(&[("rc", Some(JValue::Int(0)))])], TICKET_ID), Some("rec-1"));
    }

    /// D4: 글이 아닌 `started_at` 은 빈 글로 정렬하고, 글이 아닌 `id` 는 JSON 표기로 보인다.
    #[test]
    fn record_fields_not_text_follow_json() {
        let numeric = candidate(&[("id", Some(text("n"))), ("started_at", Some(JValue::Int(5)))]);
        let dated = candidate(&[("id", Some(text("d"))), ("started_at", Some(text("2026")))]);
        assert_eq!(picked(&[dated.clone(), numeric.clone()], TICKET_ID), Some("d"));
        let null_id = candidate(&[("id", Some(JValue::Null)), ("session_id", None)]);
        let reason = resume_unusable_reason(&[null_id], TICKET_ID, ROLE, HARNESS).unwrap();
        assert!(reason.starts_with("레코드 null 에 세션 id 가"), "{reason}");
        let rows = [JValue::Obj(vec![("id".into(), text("s1")), ("ticket".into(), text("T-5")), ("finished_at".into(), text("x")), ("started_at".into(), JValue::Int(5))]),
                    JValue::Obj(vec![("id".into(), text("s2")), ("ticket".into(), text("T-5")), ("finished_at".into(), text("y")), ("started_at".into(), text("2026"))])];
        assert_eq!(select_attached_raw_record(&rows, "T-5").unwrap().get("id"), Some(&text("s2")));
    }

    #[test]
    fn attach_raw_ties_pick_the_first_row() {
        let row = |id: &str| JValue::Obj(vec![("id".into(), text(id)), ("ticket".into(), text("T-4")), ("finished_at".into(), text("v")), ("started_at".into(), text("2026-01-05"))]);
        let rows = [text("not-a-dict"), row("r8"), row("r9x")];
        assert_eq!(select_attached_raw_record(&rows, "T-4").unwrap().get("id"), Some(&text("r8")));
        assert_eq!(select_attached_raw_record(&rows, "T-2").unwrap_err().to_string(), "--attach-raw 'T-2'의 완료 레코드가 없음 (티켓 기록 미존재)");
        assert_eq!(delegate_raw_stdout("h\n## stdout\nonly", "raw.txt").unwrap_err().to_string(), "첨부 raw의 stderr 경계가 없음: raw.txt");
    }
}
