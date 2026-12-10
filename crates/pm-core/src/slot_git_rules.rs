//! 슬롯 git 조작의 순수 규칙 (Python `infra/worktree_git.py`·`branch_store.py`·`submodule_git.py`·`sparse_checkout.py`·
//! `slot_snapshot.py`·`git.py` 의 해석·검사 몫).
//!
//! git 출력 해석, 폴더 목록 검사, 원격 정체, 대여 기록에 git 상태 넣기. 파일·git 을 건드리지 않는다.
//! 값(sha, 브랜치 이름, 목록, 개수, 경로)은 표준 출력에서만 읽고, 메시지에 넣는 git 출력은 받은 글(표준 출력 뒤 표준 오류)이다.
//! 바깥 입력에서 해석이 실패하는 자리는 panic 하지 않고 None 이나 Python 과 같은 오류 글로 돌려준다.

use crate::exit::EngineError;
use crate::gitattributes_rules::py_split_whitespace;
use crate::ticket_rules::{is_py_digit, py_decimal_value};
use crate::worktree_records::{
    Lease, SlotFoldersRefused, BRANCH_CONFIG_PREFIX, BRANCH_FORK_KEY, BRANCH_PARENT_KEY, GIT_CONFIG_MISSING_RC,
    LEASE_ROLE_READONLY, STASH_SUBJECT_PREFIXES,
};
use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_rstrip, py_splitlines, py_strip};
use pm_pycompat::pyjson::JValue;
use regex::Regex;
use std::sync::OnceLock;

/// `_SYMREF_BRANCH_PREFIX` — `symbolic-ref HEAD` 의 브랜치 full ref 접두.
pub const SYMREF_BRANCH_PREFIX: &str = "refs/heads/";
/// `SPARSE_CHECKOUT_MIN_GIT` — bare 공용 저장소의 슬롯에 폴더 제한을 거는 git 하한.
pub const SPARSE_CHECKOUT_MIN_GIT: (u32, u32) = (2, 36);
/// `_GIT_VERSION_RE`.
const GIT_VERSION_PATTERN: &str = r"git version (\d+)\.(\d+)";
/// `_WINDOWS_DRIVE_RE`.
const WINDOWS_DRIVE_PATTERN: &str = r"^[A-Za-z]:";
/// `_TREE_OBJECT_TYPE` — `ls-tree` 의 폴더 항목 종류.
pub const TREE_OBJECT_TYPE: &str = "tree";
/// `_GITLINK_OBJECT_TYPE` — `ls-tree` 의 submodule 항목 종류.
pub const GITLINK_OBJECT_TYPE: &str = "commit";
/// `_GITLINK_MODE` — 인덱스의 submodule(gitlink) 항목 모드.
pub const GITLINK_MODE: &str = "160000";
/// `_SKIP_WORKTREE_TAG` — `ls-files -t` 태그. 추적하지만 폴더 제한으로 꺼내지 않은 항목.
pub const SKIP_WORKTREE_TAG: &str = "S";
/// 메시지에 넣는 git 출력의 글자 수 상한(Python `[:200]`).
pub const EXCERPT_CHARS: usize = 200;
/// `ls-tree -z`·`ls-files -z` 의 항목 칸 수.
const LS_TREE_FIELDS: usize = 3;
const LS_FILES_STAGE_FIELDS: usize = 4;
/// 원격 정체의 기본 포트(`ssh`·`https`).
const DEFAULT_PORTS: [(&str, u32); 2] = [("ssh", 22), ("https", 443)];
/// URL 포트 상한(`0 <= port <= 65535`).
const MAX_URL_PORT: u32 = 65_535;
/// NFKC 정규화 결과에 `/?#@:` 가 들어가는 비ASCII 글자(Python 3.12 `unicodedata` 15.0 에서 모든 코드 포인트를 돌려 만든 표).
/// `urllib.parse._checknetloc` 이 이 글자가 든 netloc 을 `ValueError` 로 거절한다.
const NFKC_DELIMITER_CHARS: [char; 19] = [
    '\u{2047}', '\u{2048}', '\u{2049}', '\u{2100}', '\u{2101}', '\u{2105}', '\u{2106}', '\u{2a74}', '\u{fe13}', '\u{fe16}',
    '\u{fe55}', '\u{fe56}', '\u{fe5f}', '\u{fe6b}', '\u{ff03}', '\u{ff0f}', '\u{ff1a}', '\u{ff1f}', '\u{ff20}',
];
/// `urlsplit` 이 왼쪽에서 떼는 C0 제어 문자와 공백의 끝(`\x00`~`\x20`).
const WHATWG_C0_CONTROL_OR_SPACE_LAST: char = ' ';
/// `urlsplit` 이 어디서나 지우는 글자.
const UNSAFE_URL_CHARS: [char; 3] = ['\t', '\r', '\n'];

// ── 공통 ─────────────────────────────────────────────────────────────────

/// Python `s[:n]` — 앞 n 글자.
pub fn py_prefix_chars(text: &str, count: usize) -> &str {
    match text.char_indices().nth(count) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// 메시지에 넣는 git 출력 — 받은 글의 앞뒤 공백을 떼고 앞 200 글자(Python `str(out).strip()[:200]`).
pub fn excerpt(received: &str) -> &str {
    py_prefix_chars(py_strip(received), EXCERPT_CHARS)
}

/// Python `str.partition(sep)` — (앞, 구분자가 있었는가, 뒤).
fn partition<'a>(text: &'a str, sep: char) -> (&'a str, bool, &'a str) {
    match text.split_once(sep) {
        Some((head, tail)) => (head, true, tail),
        None => (text, false, ""),
    }
}

/// Python `s[start:]` 의 바이트 자리(넘치면 빈 글). `start` 는 ASCII 접두의 길이다.
fn py_slice_from(text: &str, start: usize) -> &str {
    text.get(start..).unwrap_or("")
}

/// Python `s[start:-end]`(ASCII 접두·접미 길이). 겹치면 빈 글.
fn py_slice_between(text: &str, start: usize, end: usize) -> &str {
    if start + end >= text.len() {
        return "";
    }
    &text[start..text.len() - end]
}

/// Python `str.split(maxsplit=1)` — 앞 공백을 건너뛴 첫 조각과, 그 뒤 공백을 건너뛴 나머지(나머지가 없으면 None).
pub(crate) fn py_split_first_whitespace(text: &str) -> Option<(&str, Option<&str>)> {
    let trimmed = text.trim_start_matches(py_isspace);
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(py_isspace) {
        None => Some((trimmed, None)),
        Some(at) => {
            let rest = trimmed[at..].trim_start_matches(py_isspace);
            Some((&trimmed[..at], (!rest.is_empty()).then_some(rest)))
        }
    }
}

/// Python 의 `$` 처럼 끝 또는 마지막 줄바꿈 앞에서 맞는다.
fn py_dollar_captures<'t>(re: &Regex, text: &'t str) -> Option<regex::Captures<'t>> {
    re.captures(text).or_else(|| text.strip_suffix('\n').and_then(|trimmed| re.captures(trimmed)))
}

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("고정 정규식"))
}

/// Python `int()` 가 읽는 10진 숫자 열(`\d`, 앞 0 은 뗀다). 숫자 아닌 글자가 있으면 None.
fn decimal_digits(text: &str) -> Option<String> {
    let digits: Option<String> =
        text.chars().map(|c| py_decimal_value(c).and_then(|value| char::from_digit(value, 10))).collect();
    let digits = digits?;
    if digits.is_empty() {
        return None;
    }
    let normalized = digits.trim_start_matches('0');
    Some(if normalized.is_empty() { "0".to_string() } else { normalized.to_string() })
}

/// 앞 0 을 뗀 10진 글 둘의 크기 비교.
fn compare_decimal(left: &str, right: &str) -> std::cmp::Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

// ── 작업 폴더 목록 ───────────────────────────────────────────────────────

/// `worktree list --porcelain` 한 항목(슬롯 칸은 infra 가 채운다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: String,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
}

/// `_parse_worktree_porcelain` 의 해석 — `worktree <경로>` 줄이 새 항목을 연다. 그 앞 잡음과 모르는 속성은 버린다.
/// `branch refs/heads/<b>` 는 접두를 뗀다. 경로에 줄바꿈이 있으면 앞줄만 경로다(Python 과 같다).
pub fn parse_worktree_porcelain(stdout: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for raw in py_splitlines(stdout, false) {
        let line = py_rstrip(raw);
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.extend(current.take());
            current = Some(WorktreeEntry { path: py_strip(path).to_string(), branch: None, detached: false, bare: false });
            continue;
        }
        let Some(entry) = current.as_mut() else { continue };
        if line == "bare" {
            entry.bare = true;
        } else if line == "detached" {
            entry.detached = true;
        } else if let Some(reference) = line.strip_prefix("branch ") {
            let reference = py_strip(reference);
            entry.branch = Some(reference.strip_prefix(SYMREF_BRANCH_PREFIX).unwrap_or(reference).to_string());
        }
    }
    entries.extend(current);
    entries
}

/// `_git_slot_numbers` 의 한 항목 — 슬롯 식별자가 `work/<repo>_<ASCII 숫자>` 면 그 번호(D14: 유니코드 숫자는 번호가 아니다).
/// u64 를 넘는 번호는 `OverflowError` 엔진 오류다.
pub fn slot_number(repo: &str, slot: &str) -> Result<Option<u64>, EngineError> {
    let Some(tail) = slot.strip_prefix(&format!("work/{repo}_")) else { return Ok(None) };
    if tail.is_empty() || !tail.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    tail.parse::<u64>()
        .map(Some)
        .map_err(|_| EngineError::new("OverflowError", format!("슬롯 번호가 u64 범위를 넘는다: {}", py_repr_str(slot))))
}

/// `current_branch` 의 해석 — `refs/heads/<b>` 에서 접두를 정확히 뗀 이름. 그 꼴이 아니거나 이름이 비면 None.
pub fn branch_from_symref(stdout: &str) -> Option<String> {
    let reference = py_strip(stdout);
    let name = reference.strip_prefix(SYMREF_BRANCH_PREFIX)?;
    (!name.is_empty()).then(|| name.to_string())
}

/// `_slot_head`·`_resolve_base_commit` 의 값 — 표준 출력의 앞뒤 공백을 뗀 글(비면 None).
pub fn stripped_value(stdout: &str) -> Option<String> {
    let value = py_strip(stdout);
    (!value.is_empty()).then(|| value.to_string())
}

/// `_porcelain_status_lines` — `status --porcelain` 의 항목 줄(`XY <경로>`)만. 경고 줄·빈 줄은 버린다.
pub fn porcelain_status_lines(text: &str) -> Vec<&str> {
    py_splitlines(text, false)
        .into_iter()
        .filter(|line| !py_strip(line).is_empty() && line.chars().nth(2) == Some(' '))
        .collect()
}

// ── submodule ────────────────────────────────────────────────────────────

/// `_parse_submodule_entries` — `<표시><sha> <경로>[ (<describe>)]` 줄마다 (표시 글자, 경로). describe 는 표시가 ` `·`+` 일 때만
/// 뗀다. 조각이 둘 못 되는 줄은 버린다.
pub fn parse_submodule_entries(stdout: &str) -> Vec<(char, String)> {
    let mut entries = Vec::new();
    for line in py_splitlines(stdout, false) {
        let Some((_, Some(rest))) = py_split_first_whitespace(line) else { continue };
        let flag = line.chars().next().expect("조각이 있는 줄은 비지 않는다");
        let mut path = rest;
        if matches!(flag, ' ' | '+') && path.ends_with(')') {
            if let Some((candidate, describe)) = path.rsplit_once(" (") {
                let inner = &describe[..describe.len() - 1];
                if !inner.is_empty() && !inner.chars().any(py_isspace) {
                    path = candidate;
                }
            }
        }
        entries.push((flag, path.to_string()));
    }
    entries
}

/// `_parse_submodule_paths` — 경로만.
pub fn parse_submodule_paths(stdout: &str) -> Vec<String> {
    parse_submodule_entries(stdout).into_iter().map(|(_, path)| path).collect()
}

/// `_snapshot_submodule_pins` 의 해석 — 줄마다 (경로, pin). pin 은 첫 조각에서 표시 `+`·`-`·`U` 를 뗀 것이다.
pub fn submodule_pins(stdout: &str) -> Vec<(String, String)> {
    let mut pins = Vec::new();
    for line in py_splitlines(stdout, false) {
        let Some((_, path)) = parse_submodule_entries(line).into_iter().next() else { continue };
        let (first, _) = py_split_first_whitespace(line).expect("항목이 있는 줄은 조각이 있다");
        let pin = match first.chars().next() {
            Some('+' | '-' | 'U') => &first[1..],
            _ => first,
        };
        pins.push((path, pin.to_string()));
    }
    pins
}

// ── sparse-checkout ──────────────────────────────────────────────────────

/// `_normalize_folders` — 끝 `/` 하나를 떼고 형식을 본다. 빈 목록·절대경로·NUL·역슬래시·빈 항목·`.`/`..`/빈 조각은 거부.
pub fn normalize_folders(folders: &[String], target: &str) -> Result<Vec<String>, SlotFoldersRefused> {
    static DRIVE: OnceLock<Regex> = OnceLock::new();
    if folders.is_empty() {
        return Err(SlotFoldersRefused::new(target, "폴더 목록이 비어 있다. 꺼낼 폴더를 하나 이상 준다"));
    }
    let mut normalized = Vec::new();
    for raw in folders {
        let folder = raw.strip_suffix('/').unwrap_or(raw);
        let reason = if raw.starts_with('/') || regex(&DRIVE, WINDOWS_DRIVE_PATTERN).is_match(raw) {
            "절대경로다(저장소 루트 기준 상대 경로만 받는다)"
        } else if raw.contains('\0') {
            "NUL 문자가 든 경로다"
        } else if raw.contains('\\') {
            "역슬래시 구분자다(`/` 만 받는다)"
        } else if folder.is_empty() {
            "빈 항목이다"
        } else if folder.split('/').any(|part| matches!(part, "" | "." | "..")) {
            "`.`·`..`·빈 조각이 든 경로다"
        } else {
            normalized.push(folder.to_string());
            continue;
        };
        return Err(SlotFoldersRefused::new(target, format!("{}: {reason}", py_repr_str(raw))));
    }
    Ok(normalized)
}

/// `_require_sparse_git` 의 판정 — 종료 코드 0 의 표준 출력에서 `git version X.Y` 를 읽어 2.36 이상인지.
pub fn require_sparse_version(code: i32, stdout: &str, received: &str, target: &str) -> Result<(), SlotFoldersRefused> {
    static VERSION: OnceLock<Regex> = OnceLock::new();
    let found = if code == 0 { regex(&VERSION, GIT_VERSION_PATTERN).captures(stdout) } else { None };
    let Some(found) = found else {
        return Err(SlotFoldersRefused::new(target, format!("git 버전을 읽지 못했다 (rc={code}): {}", excerpt(received))));
    };
    let major = decimal_digits(&found[1]).expect("정규식이 고른 숫자");
    let minor = decimal_digits(&found[2]).expect("정규식이 고른 숫자");
    let (need_major, need_minor) = (SPARSE_CHECKOUT_MIN_GIT.0.to_string(), SPARSE_CHECKOUT_MIN_GIT.1.to_string());
    let older = compare_decimal(&major, &need_major).then_with(|| compare_decimal(&minor, &need_minor)).is_lt();
    if older {
        return Err(SlotFoldersRefused::new(
            target,
            format!(
                "git {major}.{minor} 은 bare 공용 저장소의 슬롯에 폴더 제한을 바르게 걸지 못한다. git {need_major}.{need_minor} 이상이 필요하다"
            ),
        ));
    }
    Ok(())
}

/// `_require_tree_folders` 의 폴더 하나 — `ls-tree -z <ref> -- <폴더>` 결과에서 그 경로 그대로의 항목이 tree 인지.
pub fn check_tree_folder(
    folder: &str,
    git_ref: &str,
    code: i32,
    stdout: &str,
    received: &str,
    target: &str,
) -> Result<(), SlotFoldersRefused> {
    if code != 0 {
        return Err(SlotFoldersRefused::new(
            target,
            format!("`git ls-tree {git_ref} -- {folder}` 실패 (rc={code}): {}", excerpt(received)),
        ));
    }
    let mut kinds: Vec<(&str, &str)> = Vec::new();
    for record in stdout.split('\0') {
        let (meta, tab, path) = partition(record, '\t');
        let fields = py_split_whitespace(meta);
        if tab && fields.len() == LS_TREE_FIELDS {
            dict_set(&mut kinds, path, fields[1]);
        }
    }
    let reason = match kinds.iter().find(|(path, _)| *path == folder).map(|(_, kind)| *kind) {
        Some(TREE_OBJECT_TYPE) => return Ok(()),
        None => format!("{git_ref} 에 없는 폴더다"),
        Some(GITLINK_OBJECT_TYPE) => "submodule 경로다(폴더만 받는다)".to_string(),
        Some(_) => "파일 경로다(폴더만 받는다)".to_string(),
    };
    Err(SlotFoldersRefused::new(target, format!("{}: {reason}", py_repr_str(folder))))
}

/// Python dict 의 `d[key] = value` — 있는 키는 그 자리에서 바꾸고 없으면 끝에 더한다.
fn dict_set<K: PartialEq, V>(pairs: &mut Vec<(K, V)>, key: K, value: V) {
    match pairs.iter_mut().find(|(existing, _)| *existing == key) {
        Some((_, slot)) => *slot = value,
        None => pairs.push((key, value)),
    }
}

/// `_config_bool` — `config --type=bool --get <key>`. 종료 코드 1 은 값 없음(None), 그 밖의 0 아님은 거부. 값은 표준 출력 첫 줄.
pub fn config_bool(key: &str, code: i32, stdout: &str, received: &str, target: &str) -> Result<Option<bool>, SlotFoldersRefused> {
    if code == GIT_CONFIG_MISSING_RC {
        return Ok(None);
    }
    if code != 0 {
        return Err(SlotFoldersRefused::new(target, format!("`git config --get {key}` 실패 (rc={code}): {}", excerpt(received))));
    }
    let first = stdout.split('\n').next().expect("split 은 조각 하나 이상");
    Ok(Some(py_strip(first) == "true"))
}

/// `slot_folders` 의 cone 아님 거부 글.
pub fn not_cone_refused(slot: &str) -> SlotFoldersRefused {
    SlotFoldersRefused::new(
        slot,
        "cone 이 아닌 폴더 제한(패턴 지정)이라 폴더 목록으로 보고하지 않는다. 슬롯에서 \
         `git sparse-checkout set --cone <폴더…>` 로 바꾸거나 `git sparse-checkout disable` 로 푼다",
    )
}

/// `slot_folders` 의 목록 읽기 — `-c core.quotePath=false sparse-checkout list` 의 종료 코드가 0 이 아니면 거부, 0 이면 표준
/// 출력을 줄마다 읽는다. `"` 로 시작하는 줄은 git C 인용(바이트 단위 8진 escape 포함)을 풀어 UTF-8 로 읽는다. 풀지 못하면 거부.
pub fn sparse_list(slot: &str, code: i32, stdout: &str, received: &str) -> Result<Vec<String>, SlotFoldersRefused> {
    if code != 0 {
        return Err(SlotFoldersRefused::new(slot, format!("`git sparse-checkout list` 실패 (rc={code}): {}", excerpt(received))));
    }
    let mut folders = Vec::new();
    for line in stdout.split('\n') {
        if line.is_empty() {
            continue;
        }
        if !line.starts_with('"') {
            folders.push(line.to_string());
            continue;
        }
        let decoded = decode_c_quoted(line)
            .ok_or_else(|| SlotFoldersRefused::new(slot, format!("Git 폴더 인용 해석 실패: {}", py_repr_str(line))))?;
        folders.push(decoded);
    }
    Ok(folders)
}

/// git C 인용 한 줄을 푼다. 닫히지 않은 인용·모르는 escape·잘못된 8진·255 를 넘는 8진·UTF-8 아닌 바이트는 None.
fn decode_c_quoted(line: &str) -> Option<String> {
    const OCTAL_DIGITS: usize = 3;
    let chars: Vec<char> = line.chars().collect();
    if chars.len() < 2 || !line.ends_with('"') {
        return None;
    }
    let value = &chars[1..chars.len() - 1];
    let mut decoded: Vec<u8> = Vec::new();
    let mut index = 0;
    while index < value.len() {
        let char = value[index];
        if char != '\\' {
            decoded.extend(char.encode_utf8(&mut [0; 4]).as_bytes());
            index += 1;
            continue;
        }
        index += 1;
        let escaped = *value.get(index)?;
        let simple = match escaped {
            'a' => Some(7),
            'b' => Some(8),
            't' => Some(9),
            'n' => Some(10),
            'v' => Some(11),
            'f' => Some(12),
            'r' => Some(13),
            '"' => Some(34),
            '\\' => Some(92),
            _ => None,
        };
        if let Some(byte) = simple {
            decoded.push(byte);
            index += 1;
        } else if escaped.is_digit(8) {
            let octal = value.get(index..index + OCTAL_DIGITS)?;
            if !octal.iter().all(|digit| digit.is_digit(8)) {
                return None;
            }
            let number = octal.iter().fold(0u32, |acc, digit| acc * 8 + digit.to_digit(8).expect("8진 숫자"));
            decoded.push(u8::try_from(number).ok()?);
            index += OCTAL_DIGITS;
        } else {
            return None;
        }
    }
    String::from_utf8(decoded).ok()
}

/// `_index_gitlink_tags` 의 읽기 — 종료 코드가 0 이 아니면 거부. `ls-files -t -s -z` 항목 가운데 모드가 160000 인 것의
/// (경로, 태그). 같은 경로는 뒤 값이 앞 자리를 덮는다(Python dict 순서).
pub fn gitlink_tags(target: &str, code: i32, stdout: &str, received: &str) -> Result<Vec<(String, String)>, SlotFoldersRefused> {
    if code != 0 {
        return Err(SlotFoldersRefused::new(target, format!("`git ls-files -t -s` 실패 (rc={code}): {}", excerpt(received))));
    }
    let mut tags: Vec<(String, String)> = Vec::new();
    for record in stdout.split('\0') {
        let (meta, tab, path) = partition(record, '\t');
        let fields = py_split_whitespace(meta);
        if tab && fields.len() == LS_FILES_STAGE_FIELDS && fields[1] == GITLINK_MODE {
            dict_set(&mut tags, path.to_string(), fields[0].to_string());
        }
    }
    Ok(tags)
}

/// `_index_gitlink_tags` 의 인자 — 경로를 주면 literal pathspec 으로 묻는다.
pub fn gitlink_tags_argv(paths: Option<&[String]>) -> Vec<String> {
    let mut argv: Vec<String> = ["ls-files", "-t", "-s", "-z"].iter().map(|arg| arg.to_string()).collect();
    if let Some(paths) = paths {
        argv.push("--".to_string());
        argv.extend(paths.iter().map(|path| format!(":(literal){path}")));
    }
    argv
}

// ── 브랜치 설정 기록 ─────────────────────────────────────────────────────

/// 브랜치별 설정 기록 `{브랜치: {키: 값}}`(Python dict 순서).
pub type BranchRecords = Vec<(String, Vec<(String, String)>)>;

/// `records.setdefault(branch, {})[key] = value`.
fn record_set(records: &mut BranchRecords, branch: &str, key: &str, value: &str) {
    match records.iter_mut().find(|(existing, _)| existing == branch) {
        Some((_, values)) => dict_set(values, key.to_string(), value.to_string()),
        None => records.push((branch.to_string(), vec![(key.to_string(), value.to_string())])),
    }
}

fn record_values<'a>(records: &'a BranchRecords, branch: &str) -> Option<&'a [(String, String)]> {
    records.iter().find(|(existing, _)| existing == branch).map(|(_, values)| values.as_slice())
}

/// 기록 한 브랜치의 값 하나.
pub fn record_value<'a>(records: &'a BranchRecords, branch: &str, key: &str) -> Option<&'a str> {
    record_values(records, branch)?.iter().find(|(existing, _)| existing == key).map(|(_, value)| value.as_str())
}

/// `_branch_config_key` — `branch.<브랜치>.<키>`.
pub fn branch_config_key(branch: &str, key: &str) -> String {
    format!("{BRANCH_CONFIG_PREFIX}{branch}.{key}")
}

/// `_branch_parent_records` 의 읽기 — 종료 코드 1 은 기록 없음(K9), 그 밖의 0 아님은 `BranchParentError` 글. `config
/// --get-regexp` 줄 `<키> <값>` 에서 `branch.<b>.pm-parent`·`pm-fork`. 한 키에 값이 여럿이면 마지막 값.
pub fn parent_records(code: i32, stdout: &str, received: &str) -> Result<BranchRecords, String> {
    if code == GIT_CONFIG_MISSING_RC {
        return Ok(BranchRecords::new());
    }
    if code != 0 {
        return Err(format!("부모 기록 읽기 실패 — `git config --get-regexp` (rc={code}): {}", excerpt(received)));
    }
    let mut records = BranchRecords::new();
    for line in py_splitlines(stdout, false) {
        let (key, _, value) = partition(line, ' ');
        for name in [BRANCH_PARENT_KEY, BRANCH_FORK_KEY] {
            let suffix = format!(".{name}");
            if key.starts_with(BRANCH_CONFIG_PREFIX) && key.ends_with(&suffix) {
                record_set(&mut records, py_slice_between(key, BRANCH_CONFIG_PREFIX.len(), suffix.len()), name, value);
            }
        }
    }
    Ok(records)
}

/// 브랜치 부모 기록 `{name, fork}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParentRecord {
    pub name: String,
    pub fork: Option<String>,
}

/// Python `repr(값 또는 None)`.
fn py_repr_option(value: Option<&str>) -> String {
    value.map_or_else(|| "None".to_string(), py_repr_str)
}

/// `_parent_record` — 둘 다 없으면 None, 하나만 있으면 기록 손상(`BranchParentError` 글).
pub fn parent_record(branch: &str, records: &BranchRecords) -> Result<Option<ParentRecord>, String> {
    let name = record_value(records, branch, BRANCH_PARENT_KEY);
    let fork = record_value(records, branch, BRANCH_FORK_KEY);
    match (name, fork) {
        (None, None) => Ok(None),
        (Some(name), Some(fork)) => Ok(Some(ParentRecord { name: name.to_string(), fork: Some(fork.to_string()) })),
        _ => Err(format!(
            "브랜치 {} 부모 기록 손상 — `{BRANCH_PARENT_KEY}`={}·`{BRANCH_FORK_KEY}`={} 중 하나만 있다",
            py_repr_str(branch),
            py_repr_option(name),
            py_repr_option(fork)
        )),
    }
}

/// `_children_of` — 부모 기록이 `parent` 를 가리키는 브랜치 이름(코드 포인트 순).
pub fn children_of(records: &BranchRecords, parent: &str) -> Vec<String> {
    let mut children: Vec<String> = records
        .iter()
        .filter(|(_, values)| values.iter().any(|(key, value)| key == BRANCH_PARENT_KEY && value == parent))
        .map(|(child, _)| child.clone())
        .collect();
    children.sort();
    children
}

/// `_read_preserved_records` 의 읽기 — 종료 코드 1 은 기록 없음(K9), 그 밖의 0 아님은 `BranchParentError` 글. 키
/// `branch.<b>.<변수>` 를 마지막 `.` 에서 잘라 `{b: {변수: 값}}`.
pub fn preserved_records(repo: &str, code: i32, stdout: &str, received: &str) -> Result<BranchRecords, String> {
    if code == GIT_CONFIG_MISSING_RC {
        return Ok(BranchRecords::new());
    }
    if code != 0 {
        return Err(format!(
            "repo {} 보존 브랜치 조회 실패 — `git config --get-regexp` (rc={code}): {}",
            py_repr_str(repo),
            excerpt(received)
        ));
    }
    let mut records = BranchRecords::new();
    for line in py_splitlines(stdout, false) {
        let (key, _, value) = partition(line, ' ');
        let (section, variable) = key.rsplit_once('.').unwrap_or(("", key));
        record_set(&mut records, py_slice_from(section, BRANCH_CONFIG_PREFIX.len()), variable, value);
    }
    Ok(records)
}

/// `_stash_subjects` 의 읽기 — 종료 코드가 0 이 아니면 `BranchParentError` 글, 0 이면 표준 출력의 줄 목록.
pub fn stash_subjects(code: i32, stdout: &str, received: &str) -> Result<Vec<String>, String> {
    if code != 0 {
        return Err(format!("`git stash list` 실패 (rc={code}): {}", excerpt(received)));
    }
    Ok(py_splitlines(stdout, false).into_iter().map(str::to_string).collect())
}

/// `_branch_stash_count` — 제목이 `WIP on <b>:`·`On <b>:` 로 시작하는 수.
pub fn branch_stash_count(subjects: &[String], branch: &str) -> usize {
    let prefixes: Vec<String> = STASH_SUBJECT_PREFIXES.iter().map(|prefix| prefix.replace("{branch}", branch)).collect();
    subjects.iter().filter(|line| prefixes.iter().any(|prefix| line.starts_with(prefix.as_str()))).count()
}

/// `_left_right_counts` 의 읽기 — 종료 코드 0 이고 표준 출력이 공백으로 가른 10진 숫자 둘이면 (왼쪽, 오른쪽). 그 밖은
/// `BranchParentError` 글이다(u64 를 넘는 수도).
pub fn left_right_counts(left: &str, right: &str, code: i32, stdout: &str, received: &str) -> Result<(u64, u64), String> {
    match counts_pair(stdout) {
        Some(counts) if code == 0 => Ok(counts),
        _ => Err(format!("`git rev-list --left-right --count {left}...{right}` 실패 (rc={code}): {}", excerpt(received))),
    }
}

/// 공백으로 가른 10진 숫자 둘.
fn counts_pair(stdout: &str) -> Option<(u64, u64)> {
    let parts = py_split_whitespace(stdout);
    let [left, right] = parts.as_slice() else { return None };
    let number = |part: &str| -> Option<u64> {
        if !part.chars().all(is_py_digit) {
            return None;
        }
        decimal_digits(part)?.parse().ok()
    };
    Some((number(left)?, number(right)?))
}

// ── 시간 제한 ─────────────────────────────────────────────────────────────

/// 환경 변수 시간 제한 설정의 값.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimeoutSetting {
    /// 제한 없음.
    Unlimited,
    /// 초(앞 0 을 뗀 10진 글. Python `int` 처럼 크기 제한이 없다).
    Seconds(String),
}

/// `PM_GIT_TIMEOUT`·`PM_SUBMODULE_TIMEOUT` 에서 "제한 없음" 으로 읽는 값.
const UNLIMITED_TIMEOUT_WORDS: [&str; 4] = ["0", "none", "unlimited", ""];

/// Python `int(text)` — 앞뒤 공백, 부호 하나, 숫자 사이 밑줄 하나씩, 유니코드 10진 숫자. (음수인가, 앞 0 을 뗀 숫자 글).
fn py_int_text(text: &str) -> Option<(bool, String)> {
    let text = py_strip(text);
    let (negative, digits) = match text.chars().next() {
        Some('+') => (false, &text[1..]),
        Some('-') => (true, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let joined: String = digits.chars().filter(|c| *c != '_').collect();
    Some((negative, decimal_digits(&joined)?))
}

/// `_resolve_submodule_timeout`·`_resolve_git_timeout` 의 규칙 — 없으면 기본값, 앞뒤 공백을 떼고 소문자로 바꾼 값이 제한 없음
/// 낱말이면 제한 없음, 정수면 양수는 그 초·0 이하는 제한 없음, 읽지 못하면 기본값.
pub fn timeout_setting(raw: Option<&str>, default_seconds: u64) -> TimeoutSetting {
    let default = TimeoutSetting::Seconds(default_seconds.to_string());
    let Some(raw) = raw else { return default };
    let lowered = py_strip(raw).to_lowercase();
    if UNLIMITED_TIMEOUT_WORDS.contains(&lowered.as_str()) {
        return TimeoutSetting::Unlimited;
    }
    match py_int_text(&lowered) {
        Some((false, digits)) if digits != "0" => TimeoutSetting::Seconds(digits),
        Some(_) => TimeoutSetting::Unlimited,
        None => default,
    }
}

// ── 원격 정체 ─────────────────────────────────────────────────────────────

/// `_git_remote_identity` 의 결과 `(종류, 호스트, 포트, 경로)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteIdentity {
    pub kind: String,
    pub host: String,
    pub port: Option<u32>,
    pub path: String,
}

impl RemoteIdentity {
    fn new(kind: &str, host: &str, port: Option<u32>, path: &str) -> RemoteIdentity {
        RemoteIdentity { kind: kind.to_string(), host: host.to_string(), port, path: path.to_string() }
    }
}

/// `urlsplit` 결과 가운데 쓰는 칸.
struct SplitUrl {
    scheme: String,
    netloc: String,
    path: String,
}

/// `urllib.parse.urlsplit(url)`(Python 3.12). `ValueError` 는 그 글.
fn url_split(url: &str) -> Result<SplitUrl, String> {
    const SCHEME_EXTRA: [char; 3] = ['+', '-', '.'];
    let mut url: String = url.trim_start_matches(|c: char| c <= WHATWG_C0_CONTROL_OR_SPACE_LAST).to_string();
    url.retain(|c| !UNSAFE_URL_CHARS.contains(&c));
    let mut scheme = String::new();
    if let Some(colon) = url.find(':') {
        let head = &url[..colon];
        let first_alpha = head.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
        if colon > 0 && first_alpha && head.chars().all(|c| c.is_ascii_alphanumeric() || SCHEME_EXTRA.contains(&c)) {
            scheme = head.to_ascii_lowercase();
            url = url[colon + 1..].to_string();
        }
    }
    let mut netloc = String::new();
    if let Some(rest) = url.strip_prefix("//") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        netloc = rest[..end].to_string();
        url = rest[end..].to_string();
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return Err("Invalid IPv6 URL".to_string());
        }
        if open && close {
            check_bracketed_netloc(&netloc)?;
        }
    }
    if let Some(at) = url.find('#') {
        url.truncate(at);
    }
    if let Some(at) = url.find('?') {
        url.truncate(at);
    }
    check_netloc(&netloc)?;
    Ok(SplitUrl { scheme, netloc, path: url })
}

/// `_check_bracketed_netloc`.
fn check_bracketed_netloc(netloc: &str) -> Result<(), String> {
    let host_and_port = netloc.rsplit_once('@').map_or(netloc, |(_, tail)| tail);
    let (before, open, bracketed) = partition(host_and_port, '[');
    let hostname = if open {
        if !before.is_empty() {
            return Err("Invalid IPv6 URL".to_string());
        }
        let (hostname, _, port) = partition(bracketed, ']');
        if !port.is_empty() && !port.starts_with(':') {
            return Err("Invalid IPv6 URL".to_string());
        }
        hostname
    } else {
        partition(host_and_port, ':').0
    };
    check_bracketed_host(hostname)
}

/// `_check_bracketed_host` — `v` 로 시작하면 IPvFuture 꼴, 아니면 IPv6 주소(범위 표시 `%zone` 허용)여야 한다.
fn check_bracketed_host(hostname: &str) -> Result<(), String> {
    static FUTURE: OnceLock<Regex> = OnceLock::new();
    if hostname.starts_with('v') {
        // Python `\Av[a-fA-F0-9]+\..+\Z` — `.` 은 줄바꿈과 맞지 않는다.
        return if regex(&FUTURE, r"\Av[a-fA-F0-9]+\..+\z").is_match(hostname) {
            Ok(())
        } else {
            Err("IPvFuture address is invalid".to_string())
        };
    }
    if hostname.parse::<std::net::Ipv4Addr>().is_ok() {
        return Err("An IPv4 address cannot be in brackets".to_string());
    }
    let (address, percent, zone) = partition(hostname, '%');
    let scoped_ok = !percent || (!zone.is_empty() && !zone.contains('%'));
    if scoped_ok && !hostname.contains('/') && address.parse::<std::net::Ipv6Addr>().is_ok() {
        return Ok(());
    }
    Err(format!("{} does not appear to be an IPv4 or IPv6 address", py_repr_str(hostname)))
}

/// `_checknetloc` — 비ASCII netloc 이 NFKC 정규화로 구분자를 만들면 `ValueError`.
fn check_netloc(netloc: &str) -> Result<(), String> {
    if netloc.is_ascii() {
        return Ok(());
    }
    if netloc.chars().any(|c| NFKC_DELIMITER_CHARS.contains(&c)) {
        return Err(format!("netloc '{netloc}' contains invalid characters under NFKC normalization"));
    }
    Ok(())
}

/// `_hostinfo` — (호스트, 포트 글). 빈 포트는 None.
fn host_info(netloc: &str) -> (&str, Option<&str>) {
    let host_info = netloc.rsplit_once('@').map_or(netloc, |(_, tail)| tail);
    let (_, open, bracketed) = partition(host_info, '[');
    let (hostname, port) = if open {
        let (hostname, _, rest) = partition(bracketed, ']');
        (hostname, partition(rest, ':').2)
    } else {
        let (hostname, _, port) = partition(host_info, ':');
        (hostname, port)
    };
    (hostname, (!port.is_empty()).then_some(port))
}

/// `SplitResult.port` — ASCII 숫자이고 0~65535 면 그 값, 아니면 `ValueError`.
fn url_port(port: Option<&str>) -> Result<Option<u32>, ()> {
    let Some(port) = port else { return Ok(None) };
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    let digits = port.trim_start_matches('0');
    if digits.len() > MAX_URL_PORT.to_string().len() {
        return Err(());
    }
    let value: u32 = if digits.is_empty() { 0 } else { digits.parse().map_err(|_| ())? };
    if value > MAX_URL_PORT {
        return Err(());
    }
    Ok(Some(value))
}

/// `_git_remote_identity` — 원격 주소를 (종류, 호스트, 포트, 경로)로. scp 꼴·`ssh`·`https` 는 `network`, 기본 포트는 None,
/// 잘못된 포트는 `invalid-<scheme>`, `://` 도 scp 꼴도 아니면 `path`. `urlsplit` 이 `ValueError` 를 내는 주소는 그 글이 오류다.
pub fn git_remote_identity(value: &str) -> Result<RemoteIdentity, String> {
    static SCP_BRACKETED: OnceLock<Regex> = OnceLock::new();
    static SCP_PLAIN: OnceLock<Regex> = OnceLock::new();
    let raw = py_strip(value).trim_end_matches('/');
    if !raw.contains("://") {
        let scp = py_dollar_captures(regex(&SCP_BRACKETED, r"^(?:[^@/]+@)?\[([^\]]+)\]:(.+)$"), raw)
            .or_else(|| py_dollar_captures(regex(&SCP_PLAIN, r"^(?:[^@/]+@)?([^:/]+):(.+)$"), raw));
        if let Some(scp) = scp {
            let path = scp[2].strip_suffix(".git").unwrap_or(&scp[2]).trim_matches('/');
            return Ok(RemoteIdentity::new("network", &scp[1].to_lowercase(), None, path));
        }
        return Ok(RemoteIdentity::new("path", "", None, raw.strip_suffix(".git").unwrap_or(raw)));
    }
    let parsed = url_split(raw)?;
    let path = parsed.path.strip_suffix(".git").unwrap_or(&parsed.path).trim_matches('/');
    let (hostname, port) = host_info(&parsed.netloc);
    let Ok(port) = url_port(port) else {
        let authority = parsed.netloc.rsplit_once('@').map_or(parsed.netloc.as_str(), |(_, tail)| tail).to_lowercase();
        return Ok(RemoteIdentity::new(&format!("invalid-{}", parsed.scheme), &authority, None, path));
    };
    let default_port = DEFAULT_PORTS.iter().find(|(scheme, _)| *scheme == parsed.scheme).map(|(_, port)| *port);
    let port = port.filter(|port| Some(*port) != default_port);
    let kind = if DEFAULT_PORTS.iter().any(|(scheme, _)| *scheme == parsed.scheme) { "network" } else { &parsed.scheme };
    Ok(RemoteIdentity::new(kind, &hostname.to_lowercase(), port, path))
}

// ── 대여 기록의 git 상태 ─────────────────────────────────────────────────

/// `_apply_git_snapshot` 의 적용 — 상태 기록이 None 이면 기존 `git` 을 그대로 둔다. 읽기 전용 슬롯은 기준 브랜치를 주면
/// `base = {branch, commit: head}`, 안 주면 기존 `base` 를 남긴다. 작업 슬롯은 `base` 를 버린다. `base` 는 맨 앞 키다.
pub fn apply_git_snapshot(lease: &mut Lease, snapshot: Option<JValue>, base_branch: Option<&str>) {
    let Some(snapshot) = snapshot else { return };
    let base = if lease.role != LEASE_ROLE_READONLY {
        None
    } else if let Some(branch) = base_branch {
        let head = snapshot.get("head").cloned().unwrap_or(JValue::Null);
        Some(JValue::Obj(vec![("branch".to_string(), JValue::Str(branch.to_string())), ("commit".to_string(), head)]))
    } else {
        match &lease.git {
            Some(git @ JValue::Obj(_)) => git.get("base").filter(|base| **base != JValue::Null).cloned(),
            _ => None,
        }
    };
    let snapshot = match (base, snapshot) {
        (Some(base), JValue::Obj(pairs)) => {
            let mut merged = vec![("base".to_string(), base)];
            merged.extend(pairs.into_iter().filter(|(key, _)| key != "base"));
            JValue::Obj(merged)
        }
        (_, snapshot) => snapshot,
    };
    lease.git = Some(snapshot);
}

#[cfg(test)]
mod tests {
    //! 비교 자료(`tests/git_parse_parity.rs`)가 맡지 않는 경계: Python `splitlines` 줄 끝 글자, ASCII 숫자만 받는 슬롯 번호,
    //! 겹치는 접두·접미 자르기, 큰 수, Python 시험 4개(원격 정체 3, submodule 표시·공백 경로 1)의 기대값.
    use super::*;

    #[test]
    fn splitlines_breaks_and_ascii_slot_numbers() {
        // `\x1c`·`\u2028` 도 줄 끝이다(Python `str.splitlines`). `lines()` 를 쓰면 한 줄로 읽는다.
        let porcelain = "worktree /a\x1cbranch refs/heads/x\u{2028}worktree /b\rdetached\r\n";
        let entries = parse_worktree_porcelain(porcelain);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].branch.as_deref(), Some("x"));
        assert!(entries[1].detached);
        assert_eq!(porcelain_status_lines(" M a\x0b?? b\u{85}warn"), [" M a", "?? b"]);
        assert_eq!(slot_number("R", "work/R_12").unwrap(), Some(12));
        for not_number in ["work/R_", "work/R_1a", "work/R_١", "work/R_²", "work/S_1", "work/R_+1", "work/R_ 1"] {
            assert_eq!(slot_number("R", not_number).unwrap(), None, "{not_number}");
        }
        let error = slot_number("R", "work/R_99999999999999999999").unwrap_err();
        assert_eq!(error.kind, "OverflowError");
    }

    #[test]
    fn overlapping_slices_and_large_numbers_do_not_panic() {
        // `branch.pm-parent` 는 접두와 접미가 겹친다(Python 은 빈 이름).
        let records = parent_records(0, "branch.pm-parent main\nbranch.pm-fork abc\n", "").unwrap();
        assert_eq!(record_value(&records, "", BRANCH_PARENT_KEY), Some("main"));
        assert_eq!(preserved_records("R", 0, "x v\n", "").unwrap()[0].0, "");
        let counts = |stdout: &str| left_right_counts("a", "b", 0, stdout, stdout);
        assert_eq!(counts("99999999999999999999999 1").unwrap_err(), "`git rev-list --left-right --count a...b` 실패 (rc=0): 99999999999999999999999 1");
        assert_eq!(counts("٣ 1"), Ok((3, 1)));
        assert!(counts("1").is_err());
        assert_eq!(timeout_setting(Some("99999999999999999999999"), 3600), TimeoutSetting::Seconds("99999999999999999999999".into()));
        assert_eq!(timeout_setting(Some("٥"), 3600), TimeoutSetting::Seconds("5".into()));
        assert!(require_sparse_version(0, "git version 99999999999999999999999.1", "", "t").is_ok());
        assert!(require_sparse_version(0, "git version 2.036", "", "t").is_ok());
        assert!(require_sparse_version(0, "git version 2.035", "", "t").is_err());
        assert_eq!(
            require_sparse_version(0, "git version 002.035", "", "t").unwrap_err().reason,
            "git 2.35 은 bare 공용 저장소의 슬롯에 폴더 제한을 바르게 걸지 못한다. git 2.36 이상이 필요하다"
        );
        assert_eq!(sparse_list("s", 0, "\"\\\"\n", "").unwrap_err().reason, "Git 폴더 인용 해석 실패: '\"\\\\\"'");
        assert!(sparse_list("s", 0, "\"\\777\"\n", "").is_err());
        assert_eq!(py_prefix_chars("가나다", 2), "가나");
    }

    /// Python `test_git_remote_identity_ipv6_decision_table`(6)·`..._normalizes_legitimate_network_notations`(3)·
    /// `..._preserves_security_relevant_parts`(3) 의 펼침 12개(비교 자료 `remote_identity` 묶음에도 같은 입력이 있다).
    #[test]
    fn remote_identity_python_tests() {
        let id = |url: &str| git_remote_identity(url).unwrap();
        let ipv6_decision_table = [
            ("ssh://git@[::1]/acme/framework.git", "https://[::1]/acme/framework", true),
            ("git@[::1]:acme/framework.git", "ssh://[::1]:22/acme/framework", true),
            ("https://[::1]:443/acme/framework.git", "ssh://[::1]/acme/framework", true),
            ("file://[::1]/acme/framework.git", "https://[::1]/acme/framework.git", false),
            ("ssh://[::1]:2222/acme/framework.git", "ssh://[::1]/acme/framework.git", false),
            ("ssh://[::1]:2222/acme/framework.git", "ssh://[::1:2222]/acme/framework.git", false),
        ];
        for (left, right, same) in ipv6_decision_table {
            assert_eq!(id(left) == id(right), same, "{left} / {right}");
        }
        let legitimate = [
            ("ssh://git@github.com:22/acme/framework.git", "https://github.com/acme/framework"),
            ("https://GITHUB.COM/acme/framework.git/", "git@github.com:acme/framework.git"),
            ("github.com:acme/framework.git", "ssh://github.com/acme/framework"),
        ];
        for (upstream, registered) in legitimate {
            assert_eq!(id(upstream), id(registered), "{upstream} / {registered}");
        }
        let security_relevant = [
            ("file://github.com/acme/framework.git", "https://github.com/acme/framework.git"),
            ("ssh://github.com:2222/acme/framework.git", "ssh://github.com:22/acme/framework.git"),
            ("https://github.com/acme/framework.git", "https://github.com/acme/other.git"),
        ];
        for (left, right) in security_relevant {
            assert_ne!(id(left), id(right), "{left} / {right}");
        }
        assert_eq!(id("ssh://git@[::1]:2222/a.git"), RemoteIdentity::new("network", "::1", Some(2222), "a"));
        assert_eq!(id("https://example.com:bad/a").kind, "invalid-https");
        assert_eq!(git_remote_identity("https://[::1/x").unwrap_err(), "Invalid IPv6 URL");
    }

    /// Python `test_parse_submodule_entries_preserves_flags_and_space_paths` 의 입력과 기대값.
    #[test]
    fn submodule_entries_flags_and_space_paths() {
        let status_out = format!(
            " {} vendor/my lib (heads/main)\n+{} nested/space child (v1-2-gabc1234)\n-{} vendor/uninitialized (archive)\nU{} vendor/conflict (archive)\n",
            "a".repeat(40),
            "b".repeat(40),
            "c".repeat(40),
            "d".repeat(40)
        );
        let entries = parse_submodule_entries(&status_out);
        assert_eq!(
            entries,
            [
                (' ', "vendor/my lib".to_string()),
                ('+', "nested/space child".to_string()),
                ('-', "vendor/uninitialized (archive)".to_string()),
                ('U', "vendor/conflict (archive)".to_string()),
            ]
        );
        assert_eq!(parse_submodule_paths(&status_out), entries.into_iter().map(|(_, path)| path).collect::<Vec<_>>());
        assert_eq!(submodule_pins(&status_out)[1], ("nested/space child".to_string(), "b".repeat(40)));
    }
}
