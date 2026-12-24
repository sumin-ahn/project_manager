//! 완료 기록·종결의 판정과 안내 글 (Python `domain/finish_rules.py` 의 4단계 R4-01 몫).
//!
//! 값 형(`StageScope`, `RepoStagePlan`)은 처음 쓰는 티켓(R4-12)이 옮긴다. 예외 `StatusObservationError`·`_CloseObservationFailure`
//! 는 R4-03 이 옮겼다(파일 끝). Python 판과 다르게 가는 곳: touches 의 글이 아닌 값은 오류(D8), hunk 머리 숫자는 ASCII 와 `u64` 범위만(D5),
//! 코드 확장자는 모든 OS 에서 한 규칙(D9), diff 추가 줄은 `\n` 으로만 나눈다(D11).

use crate::markdown_text::without_bom;
use crate::review_diff_rules::diff_block_path;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// writer 꼴 UTC 시각(`YYYY-MM-DDTHH:MM:SS[.ffffff]` 과 `Z`·`+00:00`). 필드 순서가 시각 순서다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UtcStamp {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub microsecond: u32,
}

const UTC_SUFFIXES: [&str; 2] = ["Z", "+00:00"];
/// 소수 초 자리 수 상한(마이크로초).
const FRACTION_MAX_DIGITS: usize = 6;
const MINIMUM_YEAR: u16 = 1;

fn ascii_number(text: &str) -> Option<u32> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.bytes().fold(0, |n, b| n * 10 + u32::from(b - b'0')))
}

fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `_parse_utc_iso` — writer 꼴 UTC 시각만 읽는다. 꼴(ASCII 숫자)이나 달력이 틀리면 None(함수 계약의 값).
pub fn parse_utc_iso(value: &str) -> Option<UtcStamp> {
    let body = UTC_SUFFIXES.iter().find_map(|suffix| value.strip_suffix(suffix))?;
    if !body.is_ascii() || body.len() < "YYYY-MM-DDTHH:MM:SS".len() {
        return None;
    }
    let (stamp, fraction) = body.split_at("YYYY-MM-DDTHH:MM:SS".len());
    let bytes = stamp.as_bytes();
    if [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')].iter().any(|(index, mark)| bytes[*index] != *mark) {
        return None;
    }
    let field = |range: std::ops::Range<usize>| ascii_number(&stamp[range]);
    let (year, month, day) = (field(0..4)?, field(5..7)?, field(8..10)?);
    let (hour, minute, second) = (field(11..13)?, field(14..16)?, field(17..19)?);
    let microsecond = match fraction.strip_prefix('.') {
        None if fraction.is_empty() => 0,
        Some(digits) if (1..=FRACTION_MAX_DIGITS).contains(&digits.len()) => {
            ascii_number(digits)? * 10u32.pow((FRACTION_MAX_DIGITS - digits.len()) as u32)
        }
        _ => return None,
    };
    let (year, month, day) = (year as u16, month as u8, day as u8);
    let valid = year >= MINIMUM_YEAR
        && (1..=12).contains(&month)
        && day >= 1
        && day <= days_in_month(year, month)
        && hour < 24
        && minute < 60
        && second < 60;
    valid.then_some(UtcStamp { year, month, day, hour: hour as u8, minute: minute as u8, second: second as u8, microsecond })
}

/// `_clean_touches` 가 받지 못한 값(D8). Python 판은 빈 목록이나 원소 버림으로 바꾼다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TouchesValueError {
    message: String,
}

impl TouchesValueError {
    pub const TYPE_NAME: &'static str = "값 오류";
}

impl std::fmt::Display for TouchesValueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TouchesValueError {}

/// 파일을 고치지 않는다는 `touches` 의 값.
const NO_FILES: &str = "none";

/// 다듬은 `touches` 원소가 파일이나 폴더를 가리키는지.
pub fn names_files(text: &str) -> bool {
    !text.is_empty() && text != NO_FILES
}

/// `_clean_touches` — 머리말 `touches` 값을 다듬은 글 목록으로. 없음(키 없음·null)은 빈 목록, 글은 하나, 목록은 빈 글과 `NO_FILES` 를
/// 뺀 원소. 그 밖의 값과 목록 안의 글이 아닌 원소는 오류다(D8).
pub fn clean_touches(value: Option<&Value>) -> Result<Vec<String>, TouchesValueError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Str(text)) => Ok(Some(py_strip(text)).filter(|t| names_files(t)).map(str::to_string).into_iter().collect()),
        Some(Value::Seq(items)) => {
            let mut touches = Vec::with_capacity(items.len());
            for item in items {
                let Value::Str(text) = item else {
                    return Err(TouchesValueError { message: format!("touches 목록에 글이 아닌 값이 있다: {}", item.type_name()) });
                };
                let text = py_strip(text);
                if names_files(text) {
                    touches.push(text.to_string());
                }
            }
            Ok(touches)
        }
        Some(other) => Err(TouchesValueError { message: format!("touches 값이 글이나 글 목록이 아니다: {}", other.type_name()) }),
    }
}

/// `_PM_DIRECT_CODE_SUFFIXES` — PM-direct 조건 (b) 의 코드 확장자.
const PM_DIRECT_CODE_SUFFIXES: [&str; 18] = [
    ".c", ".cc", ".cpp", ".cs", ".go", ".java", ".js", ".jsx", ".kt", ".kts", ".php", ".py", ".rb", ".rs", ".sh", ".swift", ".ts", ".tsx",
];
const PM_DIRECT_TIER: &str = "pm-direct";
/// PM-direct 조건 (a) 의 touches 파일 수 상한.
const PM_DIRECT_FILE_LIMIT: usize = 2;
const TEST_DIRECTORY_NAMES: [&str; 2] = ["tests", "test"];
const TEST_NAME_PREFIX: &str = "test_";
const TEST_NAME_SUFFIXES: [&str; 5] = ["_test.py", ".test.js", ".test.ts", ".spec.js", ".spec.ts"];

/// 경로의 마디(`\` 를 `/` 로 바꾸고 빈 마디와 `.` 마디를 뺀다).
fn path_parts(path: &str) -> impl Iterator<Item = &str> {
    path.split(['/', '\\']).filter(|part| !part.is_empty() && *part != ".")
}

/// `Path(path).suffix.lower()` — 모든 OS 에서 `PurePosixPath` 의 규칙(D9): 마지막 마디의 마지막 `.` 이 처음도 끝도 아니면 그 뒤.
fn lower_suffix(path: &str) -> String {
    let name = path_parts(path).last().unwrap_or("");
    match name.rfind('.') {
        Some(index) if index > 0 && index + 1 < name.len() => name[index..].to_lowercase(),
        _ => String::new(),
    }
}

/// `_is_changed_test_path` — 바뀐 경로가 시험 파일인가.
pub fn is_changed_test_path(path: &str) -> bool {
    let parts: Vec<&str> = path_parts(py_strip(path)).collect();
    let name = parts.last().copied().unwrap_or("");
    parts.iter().any(|part| TEST_DIRECTORY_NAMES.contains(part))
        || name.starts_with(TEST_NAME_PREFIX)
        || TEST_NAME_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

/// `pm_direct_finish_warnings` — PM-direct 조건 (a)·(b) 재검 안내(막지 않는다). 티어가 `pm-direct` 가 아니면 빈 목록.
pub fn pm_direct_finish_warnings<S: AsRef<str>, T: AsRef<str>, U: AsRef<str>>(
    tier: Option<&str>,
    touches: &[S],
    changed_paths: &[T],
    touched_file_count: Option<usize>,
    unresolved_directories: &[U],
) -> Vec<String> {
    if tier != Some(PM_DIRECT_TIER) {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    let file_count = touched_file_count.unwrap_or(touches.len());
    if !unresolved_directories.is_empty() {
        let names: Vec<&str> = unresolved_directories.iter().map(AsRef::as_ref).collect();
        warnings.push(format!(
            "PM-direct 조건 (a) 재확인: directory touches 파일 수를 해소하지 못했습니다(상향 기본값): {}.",
            names.join(", ")
        ));
    } else if file_count > PM_DIRECT_FILE_LIMIT {
        warnings.push(format!("PM-direct 조건 (a) 위반: touches가 {file_count}개 파일입니다(2개 이하 필요)."));
    }
    let code_changed = changed_paths.iter().any(|path| PM_DIRECT_CODE_SUFFIXES.contains(&lower_suffix(path.as_ref()).as_str()));
    let test_changed = changed_paths.iter().any(|path| is_changed_test_path(path.as_ref()));
    if code_changed && !test_changed {
        warnings.push("PM-direct 조건 (b) 재확인: 코드 파일 diff가 있지만 신규/수정 테스트가 보이지 않습니다.".to_string());
    }
    warnings
}

const FRONTMATTER_FENCE: &str = "---";
const FRONTMATTER_CLOSE: &str = "\n---";

/// `_frontmatter_head` — 맨 앞 BOM 을 떼고 `---` 로 시작하면 첫 `\n---` 앞까지(없으면 전부), 아니면 빈 글.
pub fn frontmatter_head(text: &str) -> &str {
    let text = without_bom(text);
    if !text.starts_with(FRONTMATTER_FENCE) {
        return "";
    }
    match text[FRONTMATTER_FENCE.len()..].find(FRONTMATTER_CLOSE) {
        Some(offset) => &text[..FRONTMATTER_FENCE.len() + offset],
        None => text,
    }
}

const SCALAR_QUOTES: [char; 2] = ['"', '\''];
const SCALAR_COMMENT: char = '#';

/// `_fallback_frontmatter_scalar(text, key)` — `key: 값` 한 줄 값의 보수적 복구. 공백 `\s` 는 regex crate 의 표(공통 규칙).
pub fn fallback_frontmatter_scalar(text: &str, key: &str) -> Option<String> {
    let pattern = Regex::new(&format!(r"(?m)^{}\s*:\s*(.*?)\s*$", regex::escape(key))).expect("escape 한 키의 정규식");
    let captures = pattern.captures(text)?;
    let raw = py_strip(captures.get(1).map_or("", |m| m.as_str()));
    let first = raw.chars().next()?;
    let inner = if SCALAR_QUOTES.contains(&first) && raw.len() >= 2 && raw.ends_with(first) {
        py_strip(&raw[first.len_utf8()..raw.len() - first.len_utf8()])
    } else {
        py_strip(raw.split(SCALAR_COMMENT).next().unwrap_or(""))
    };
    (!inner.is_empty()).then(|| inner.to_string())
}

/// `_WORKTREE_TOUCH_PREFIX` (`^work/[^/]+_\d+(?:/|$)`).
fn worktree_touch_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^work/[^/]+_\d+(?:/|$)").expect("슬롯 접두 정규식"))
}

/// Python `$` 가 끝 줄바꿈 하나 앞에서도 맞는 갈래(`work/a_1\n`).
fn worktree_touch_slot_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^work/[^/]+_\d+$").expect("슬롯 이름 정규식"))
}

/// `_has_worktree_touch_prefix` — touch 가 `work/<repo>_<N>` 슬롯 접두를 가졌는가.
pub fn has_worktree_touch_prefix(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let mut norm = normalized.as_str();
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest;
    }
    worktree_touch_prefix_re().is_match(norm) || norm.strip_suffix('\n').is_some_and(|text| worktree_touch_slot_re().is_match(text))
}

/// `scope_covers` — `path` 가 선언 스코프에 덮이는가(같음 또는 선언 폴더 아래).
pub fn scope_covers<S: AsRef<str>>(pathspec: &[S], path: &str) -> bool {
    pathspec.iter().any(|rel| {
        let rel = rel.as_ref();
        path == rel || path.strip_prefix(rel.trim_end_matches('/')).is_some_and(|rest| rest.starts_with('/'))
    })
}

/// 상태 줄의 코드 두 글자와 공백 하나.
const DIRTY_ENTRY_CODE_WIDTH: usize = 3;

/// `_dirty_entry_path` — `"XY path"` 줄의 경로(글자 셋 뒤, 글자 경계로 자른다).
pub fn dirty_entry_path(line: &str) -> &str {
    match line.char_indices().nth(DIRTY_ENTRY_CODE_WIDTH) {
        Some((index, _)) => &line[index..],
        None => "",
    }
}

/// `_COMMITTED_ENTRY_CODE` — 남은 변경 목록에서 커밋된 항목을 싣는 표시.
pub const COMMITTED_ENTRY_CODE: &str = "CM";
const LOCAL_RUNTIME_ROOT: &str = ".project_manager/.local";

/// `_is_local_runtime_path` — clone 로컬 런타임 상태(`.project_manager/.local` 과 그 아래)인가.
pub fn is_local_runtime_path(path: &str) -> bool {
    path == LOCAL_RUNTIME_ROOT || path.strip_prefix(LOCAL_RUNTIME_ROOT).is_some_and(|rest| rest.starts_with('/'))
}

/// `_PRIVATE_REF_UNCOMMITTED_NOTE`.
pub const PRIVATE_REF_UNCOMMITTED_NOTE: &str = " (미커밋 신규)";

/// `_PRIVATE_REF_UNMERGED_NOTE.format(sha=)`.
pub fn private_ref_unmerged_note(sha: &str) -> String {
    format!(" (통합 미반영 {sha})")
}

/// `_DIFF_HUNK_HEADER_RE` 를 ASCII 숫자로(D5).
fn diff_hunk_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^@@ -[0-9]+(?:,[0-9]+)? \+([0-9]+)(?:,[0-9]+)? @@").expect("hunk 머리 정규식"))
}

const DIFF_BLOCK_PREFIX: &str = "diff --git ";

/// hunk 머리의 새 파일 시작 줄. 꼴이 틀리거나 `u64` 를 넘으면 None(그 hunk 의 줄은 세지 않는다, D5).
fn hunk_new_start(line: &str) -> Option<u64> {
    diff_hunk_header_re().captures(line)?.get(1)?.as_str().parse().ok()
}

/// `_parsed_diff_added_lines` — 0-컨텍스트 unified diff → (새 파일 경로별 추가 줄 번호, 경로 미확정 머리 줄). 줄은 git 줄 구분
/// `\n` 으로만 나눈다(D11).
pub fn parsed_diff_added_lines(diff_text: &str) -> (BTreeMap<String, BTreeSet<u64>>, Vec<String>) {
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    for line in diff_text.split_inclusive('\n') {
        if line.starts_with(DIFF_BLOCK_PREFIX) {
            blocks.push(vec![line]);
        } else if let Some(block) = blocks.last_mut() {
            block.push(line);
        }
    }
    let mut added: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
    let mut unresolved = Vec::new();
    for block in blocks {
        let Some(path) = diff_block_path(&block) else {
            unresolved.push(block[0].trim_end_matches(['\r', '\n']).to_string());
            continue;
        };
        let mut current_line: Option<u64> = None;
        for line in &block[1..] {
            if line.starts_with("@@") {
                current_line = hunk_new_start(line);
                continue;
            }
            let Some(number) = current_line else { continue };
            if line.starts_with('\\') {
                continue;
            }
            if line.starts_with('+') {
                added.entry(path.clone()).or_default().insert(number);
                current_line = number.checked_add(1);
            } else if !line.starts_with('-') {
                current_line = number.checked_add(1);
            }
        }
    }
    (added, unresolved)
}

/// `_canonical_touch_path` — touches 경로를 귀속 비교용 POSIX 상대 표기로.
fn canonical_touch_path(path: &str) -> String {
    let normalized = py_strip(path).replace('\\', "/");
    let mut text = normalized.as_str();
    while let Some(rest) = text.strip_prefix("./") {
        text = rest;
    }
    let text = text.trim_end_matches('/');
    if text.is_empty() { ".".to_string() } else { text.to_string() }
}

/// `_touch_contains` — parent touches 가 child 를 포함하는가(마디 경계).
fn touch_contains(parent: &str, child: &str) -> bool {
    let parent = canonical_touch_path(parent);
    let child = canonical_touch_path(child);
    parent == "." || child == parent || child.strip_prefix(parent.as_str()).is_some_and(|rest| rest.starts_with('/'))
}

const PATHSPEC_MAGIC_PREFIX: &str = ":(";
const GLOB_CHARACTERS: [char; 3] = ['*', '?', '['];

/// `_touch_claims_path` — touches 선언이 바뀐 파일을 포함하는가. 경로 magic·glob 은 참(과다 측정 쪽).
pub fn touch_claims_path(touch: &str, changed_path: &str) -> bool {
    let canonical = canonical_touch_path(touch);
    if canonical.starts_with(PATHSPEC_MAGIC_PREFIX) || canonical.contains(GLOB_CHARACTERS) {
        return true;
    }
    touch_contains(&canonical, changed_path)
}

/// `_CLOSE_CODE_TREE_MISSING.format(key=, branch=, folders=)`.
pub fn close_code_tree_missing(key: &str, branch: &str, folders: usize) -> String {
    format!(
        "묶음 기록 {key} {branch} 를 체크아웃한 작업 트리가 없다 — 대여 기록의 작업 폴더 {folders}곳이 속한 저장소의 작업 트리를 모두 보았다. 재배치가 충돌로 멈춘 트리는 목록에 브랜치 없이 나오므로 그 브랜치를 쥔 것으로 보이지 않는다 — 그 트리의 재배치를 끝내거나 되돌린 뒤 다시 실행하라."
    )
}

/// `_CLOSE_TREE_AMBIGUOUS.format(branch=, count=, trees=)`. `trees` 는 부르는 쪽이 `", "` 로 이은 표시 글.
pub fn close_tree_ambiguous(branch: &str, count: usize, trees: &str) -> String {
    format!("{branch} 를 체크아웃한 작업 트리가 {count}개다 ({trees}) — 어느 트리에서 돌지 고르지 않는다. 한 트리만 그 브랜치를 쥐게 한 뒤 다시 실행하라.")
}

/// `_INTEGRATION_TIP_UNDECLARED.format(ticket=)`.
pub fn integration_tip_undeclared(ticket: &str) -> String {
    format!(
        "{ticket} 묶음 기록이 통합 브랜치(base_branch)를 선언하지 않았다 — 완료 기록의 측정 폭·사설 참조 판정·남은 변경 인구가 그 기준을 입력으로 받는다. `pm board cluster show <묶음>` 으로 묶음 기록을 확인하고 `base_branch` 를 채운 뒤 다시 실행하라."
    )
}

/// `_INTEGRATION_TIP_UNRESOLVED.format(ticket=, branch=, tree=)`.
pub fn integration_tip_unresolved(ticket: &str, branch: &str, tree: &str) -> String {
    format!("{ticket} 묶음 기록이 선언한 통합 브랜치 {branch} 가 이 코드 트리에 없다 ({tree}) — 판정 기준을 해소하지 못했다. 묶음 기록의 통합 브랜치 이름과 이 트리의 브랜치를 대조하라.")
}

/// `_RESIDUAL_POPULATION_UNRESOLVED.format(ticket=, tip=)`.
pub fn residual_population_unresolved(ticket: &str, tip: &str) -> String {
    format!("{ticket} 통합 브랜치 tip 으로 커밋된 인구를 읽지 못했다 ({tip}) — 남은 변경 판정 인구가 성립하지 않는다. 이 트리에서 그 브랜치가 해소되는지 확인하라.")
}

/// `_UNBORN_BASELINE_GUARD_OFF.format(ticket=, branch=)`.
pub fn unborn_baseline_guard_off(ticket: &str, branch: &str) -> String {
    format!("{ticket} 기준선 없음 — 묶음 기록이 선언한 통합 브랜치 {branch} 가 이 트리가 든 그 브랜치이고 커밋이 0이다. 잴 범위(기준선·HEAD)가 없어 이 기준의 가드를 끕니다(측정 불가 = 가드 off).")
}

/// `_UNBORN_SKELETON_NOTE.format(ticket=, count=)`.
pub fn unborn_skeleton_note(ticket: &str, count: usize) -> String {
    format!("{ticket} 기준선 없음(커밋 0) — 선언 스코프 밖 {count}건은 이 티켓의 남은 변경이 아니라 아직 아무도 커밋하지 않은 뼈대다(차단하지 않음). 뼈대를 저장소에 실으려면 `git add -A` 로 따로 커밋하라.")
}

// ── 관측 실패 (R4-03 이 처음 던진다) ─────────────────────────────────────

/// `StatusObservationError` — 상태 목록을 관측하지 못했다(판정 불능은 "변경 없음" 이 아니다). 표시는 Python `str(exc)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusObservationError(pub String);

impl StatusObservationError {
    pub const TYPE_NAME: &'static str = "StatusObservationError";
}

impl std::fmt::Display for StatusObservationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<StatusObservationError> for crate::exit::EngineError {
    fn from(error: StatusObservationError) -> Self {
        crate::exit::EngineError::new(StatusObservationError::TYPE_NAME, error.0)
    }
}

/// `_CloseObservationFailure` — 종결이 쓰는 관측(작업 트리 목록, 대여 기록)이 실패했다. 종결은 이 실패로 멈춘다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseObservationFailure(pub String);

impl CloseObservationFailure {
    pub const TYPE_NAME: &'static str = "_CloseObservationFailure";
}

impl std::fmt::Display for CloseObservationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<CloseObservationFailure> for crate::exit::EngineError {
    fn from(error: CloseObservationFailure) -> Self {
        crate::exit::EngineError::new(CloseObservationFailure::TYPE_NAME, error.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyyaml::safe_load;

    const NONE: [&str; 0] = [];

    #[test]
    fn pm_direct_warns_over_two_files() {
        let warnings = pm_direct_finish_warnings(Some("pm-direct"), &["a.py", "b.py", "c.py"], &NONE, None, &NONE);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("(a)") && warnings[0].contains("3개"));
    }

    #[test]
    fn pm_direct_counts_expanded_directory_files() {
        let warnings = pm_direct_finish_warnings(Some("pm-direct"), &["src/"], &NONE, Some(3), &NONE);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("(a)") && warnings[0].contains("3개 파일"));
    }

    #[test]
    fn pm_direct_unresolved_directory_warns() {
        let warnings = pm_direct_finish_warnings(Some("pm-direct"), &["src/"], &NONE, Some(0), &["src"]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("(a)") && warnings[0].contains("상향 기본값"));
    }

    #[test]
    fn pm_direct_code_without_test_warns() {
        let warnings = pm_direct_finish_warnings(Some("pm-direct"), &["src/app.py"], &["src/app.py"], None, &NONE);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("(b)") && warnings[0].contains("테스트"));
    }

    #[test]
    fn pm_direct_silent_for_normal_pass_and_other_tiers() {
        let both = ["src/app.py", "tests/test_app.py"];
        assert!(pm_direct_finish_warnings(Some("pm-direct"), &both, &both, None, &NONE).is_empty());
        assert!(pm_direct_finish_warnings(Some("normal"), &["a.py", "b.py", "c.py"], &["a.py"], None, &NONE).is_empty());
        assert!(pm_direct_finish_warnings(None, &["a.py", "b.py", "c.py"], &["a.py"], None, &NONE).is_empty());
    }

    /// D9: Windows Python 은 `C:.py`·`x:.rs`·`//server/share.py` 의 확장자를 빈 글로 본다. Rust 는 모든 OS 에서 POSIX 규칙이다.
    #[test]
    fn code_suffix_uses_one_rule_on_every_os() {
        for path in ["C:.py", "x:.rs", "//server/share.py"] {
            assert_eq!(pm_direct_finish_warnings(Some("pm-direct"), &NONE, &[path], None, &NONE).len(), 1, "{path}");
        }
        assert_eq!(lower_suffix("C:.py"), ".py");
        assert_eq!(lower_suffix("a/.py"), "");
        assert_eq!(lower_suffix("a/b."), "");
        assert_eq!(lower_suffix("x.\u{212a}t"), ".kt");
    }

    /// D8: Python 판은 글이 아닌 touches 를 빈 목록으로, 목록 안 글이 아닌 원소를 버린다. Rust 는 오류다.
    #[test]
    fn clean_touches_rejects_non_text() {
        let touches = |text: &str| clean_touches(safe_load(text).unwrap().get("touches"));
        assert_eq!(touches("touches: 5").unwrap_err().to_string(), "touches 값이 글이나 글 목록이 아니다: int");
        assert_eq!(touches("touches: {a: 1}").unwrap_err().to_string(), "touches 값이 글이나 글 목록이 아니다: dict");
        assert_eq!(touches("touches: [a, 3]").unwrap_err().to_string(), "touches 목록에 글이 아닌 값이 있다: int");
        assert_eq!(touches("touches: [a, null]").unwrap_err().to_string(), "touches 목록에 글이 아닌 값이 있다: null");
        assert_eq!(TouchesValueError::TYPE_NAME, "값 오류");
        // 지금 엔진이 쓰는 꼴(글 목록, 키 없음, null)은 Python 과 같다.
        assert_eq!(touches("touches: [a, ' b ', '', c]").unwrap(), ["a", "b", "c"]);
        assert_eq!(touches("touches: [' none ', none/, a]").unwrap(), ["none/", "a"]);
        assert!(touches("touches: none").unwrap().is_empty());
        assert!(touches("x: 1").unwrap().is_empty());
        assert!(touches("touches:").unwrap().is_empty());
    }

    /// D5: Python `int()` 는 hunk 머리의 비 ASCII 숫자와 `u64` 를 넘는 숫자도 읽는다. Rust 는 그 hunk 의 줄을 세지 않는다.
    #[test]
    fn hunk_header_needs_ascii_u64_digits() {
        let (added, unresolved) = parsed_diff_added_lines("diff --git a/f b/f\n@@ -1 +\u{661}\u{662} @@\n+x\n");
        assert!(added.is_empty() && unresolved.is_empty());
        let (added, _) = parsed_diff_added_lines("diff --git a/f b/f\n@@ -1 +99999999999999999999 @@\n+x\n");
        assert!(added.is_empty());
        // u64 끝에서 더하기가 넘치면 다음 줄부터 세지 않는다(panic 없음).
        let (added, _) = parsed_diff_added_lines("diff --git a/f b/f\n@@ -1 +18446744073709551615 @@\n+x\n+y\n");
        assert_eq!(added["f"], BTreeSet::from([u64::MAX]));
    }

    /// D11: Python `splitlines` 는 U+2028 등에서도 줄을 나눠 뒤 줄 번호를 민다. Rust 는 git 줄 구분 `\n` 으로만 나눈다.
    #[test]
    fn added_lines_split_on_newline_only() {
        let (added, _) = parsed_diff_added_lines("diff --git a/f b/f\n@@ -1 +1,3 @@\n+a\u{2028}b\n+c\n");
        assert_eq!(added["f"], BTreeSet::from([1, 2]));
        for separator in ["\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\u{85}", "\u{2029}", "\r"] {
            let (added, _) = parsed_diff_added_lines(&format!("diff --git a/f b/f\n@@ -1 +1,3 @@\n+a{separator}b\n+c\n"));
            assert_eq!(added["f"], BTreeSet::from([1, 2]), "{separator:?}");
        }
    }

    #[test]
    fn cut_points_follow_character_boundaries() {
        assert_eq!(dirty_entry_path("한글 경로"), "경로");
        assert_eq!(dirty_entry_path("M"), "");
        assert_eq!(parse_utc_iso("２０２６-12-10T10:10:10Z"), None);
        assert_eq!(parse_utc_iso("2026-12-10T10:10:10.5Z").map(|s| s.microsecond), Some(500_000));
    }
}
