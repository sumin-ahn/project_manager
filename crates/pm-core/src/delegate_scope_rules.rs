//! 위임 범위 감시의 상태 값과 비교 규칙 (Python `domain/delegate_scope_rules.py` 의 R4-01 몫).
//!
//! git 출력(`status --porcelain=v1 -z`, `--porcelain=v2 -z`)을 읽은 글로 받아 경로별 상태를 만들고, 위임 전후 상태에서 바뀐
//! 경로와 범위 밖 경고 글을 낸다. git 을 부르고 해시를 재는 일은 R4-09 몫이다.

use std::collections::{BTreeMap, BTreeSet};

/// `ALWAYS_ALLOWED_PATHS` — 범위 선언 없이도 허용하는 경로(지금은 없음).
pub const ALWAYS_ALLOWED_PATHS: [&str; 0] = [];

/// 상태 항목 하나(`StatusEntry`): 코드 두 글자와 경로.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusEntry {
    pub code: String,
    pub path: String,
}

/// 위임 전후의 작업 트리 상태(`WorktreeState`). `digests` 는 (경로, blob 해시), `modes` 는 (경로, `<sub>:<mW>`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeState {
    pub entries: Vec<StatusEntry>,
    pub digests: Vec<(String, String)>,
    pub modes: Vec<(String, String)>,
    pub head: String,
}

const RECORD_SEPARATOR: char = '\0';
const RENAME_OR_COPY_CODES: [char; 2] = ['R', 'C'];
/// v1 상태 줄의 최소 글자 수(코드 둘, 공백, 경로 한 글자).
const STATUS_LINE_MIN_CHARS: usize = 4;

/// `parse_porcelain_z` — v1 `-z` 출력의 경로별 상태. rename·copy 는 다음 토큰(원본 경로)을 소비해 같은 코드로 함께 싣는다.
pub fn parse_porcelain_z(output: &str) -> Vec<StatusEntry> {
    let tokens: Vec<&str> = output.split(RECORD_SEPARATOR).collect();
    let mut parsed = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let raw = tokens[index];
        index += 1;
        let chars: Vec<char> = raw.chars().collect();
        if chars.len() < STATUS_LINE_MIN_CHARS || chars[2] != ' ' {
            continue;
        }
        let code: String = chars[..2].iter().collect();
        let path: String = chars[3..].iter().collect();
        let mut from_path = "";
        if RENAME_OR_COPY_CODES.contains(&chars[0]) || RENAME_OR_COPY_CODES.contains(&chars[1]) {
            from_path = tokens.get(index).copied().unwrap_or("");
            index += 1;
        }
        if !path.is_empty() {
            parsed.push(StatusEntry { code: code.clone(), path });
        }
        if !from_path.is_empty() {
            parsed.push(StatusEntry { code, path: from_path.to_string() });
        }
    }
    parsed
}

/// v2 레코드 종류별 (경로 칸, mode 칸). `2` 는 원본 경로 토큰을 하나 더 소비한다.
fn v2_record_fields(kind: char) -> Option<(usize, usize)> {
    match kind {
        '1' => Some((8, 5)),
        '2' => Some((9, 5)),
        'u' => Some((10, 6)),
        _ => None,
    }
}
/// v2 레코드의 submodule 상태 칸.
const V2_SUBMODULE_FIELD: usize = 2;

/// `parse_porcelain_v2_modes` — v2 `-z` 출력의 `(경로, "<sub>:<mW>")`. `?`·`!` 와 칸이 모자란 레코드는 건너뛴다.
pub fn parse_porcelain_v2_modes(output: &str) -> Vec<(String, String)> {
    let tokens: Vec<&str> = output.split(RECORD_SEPARATOR).collect();
    let mut fingerprints = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let raw = tokens[index];
        index += 1;
        let Some(kind) = raw.chars().next() else { continue };
        let Some((path_at, mode_at)) = v2_record_fields(kind) else { continue };
        let fields: Vec<&str> = raw.split(' ').collect();
        if fields.len() <= path_at {
            continue;
        }
        let path = fields[path_at..].join(" ");
        if kind == '2' {
            index += 1;
        }
        if !path.is_empty() {
            fingerprints.push((path, format!("{}:{}", fields[V2_SUBMODULE_FIELD], fields[mode_at])));
        }
    }
    fingerprints
}

/// `head_moved` — 위임 중 HEAD 가 움직였는가.
pub fn head_moved(before: &WorktreeState, after: &WorktreeState) -> bool {
    before.head != after.head
}

/// Python `dict(pairs)` — 같은 키는 뒤 값.
fn last_wins(pairs: &[(String, String)]) -> BTreeMap<&str, &str> {
    pairs.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect()
}

/// `_signal_differs` — 양쪽이 다 아는 경로에서만 보강 신호를 비교한다.
fn signal_differs(before: &BTreeMap<&str, &str>, after: &BTreeMap<&str, &str>, path: &str) -> bool {
    matches!((before.get(path), after.get(path)), (Some(old), Some(new)) if old != new)
}

/// `changed_status_paths` — 전후 상태 항목 경로 가운데 상태 코드, blob 해시, mode 지문이 달라진 경로(코드 포인트 순).
pub fn changed_status_paths(before: &WorktreeState, after: &WorktreeState) -> Vec<String> {
    let codes = |state: &WorktreeState| -> BTreeMap<String, String> {
        state.entries.iter().map(|entry| (entry.path.clone(), entry.code.clone())).collect()
    };
    let (before_codes, after_codes) = (codes(before), codes(after));
    let (before_digests, after_digests) = (last_wins(&before.digests), last_wins(&after.digests));
    let (before_modes, after_modes) = (last_wins(&before.modes), last_wins(&after.modes));
    let paths: BTreeSet<&String> = before_codes.keys().chain(after_codes.keys()).collect();
    paths
        .into_iter()
        .filter(|path| {
            before_codes.get(*path) != after_codes.get(*path)
                || signal_differs(&before_digests, &after_digests, path)
                || signal_differs(&before_modes, &after_modes, path)
        })
        .cloned()
        .collect()
}

/// `_covered` — 같은 경로이거나 허용 뿌리 아래인가.
pub fn covered<S: AsRef<str>>(path: &str, allowed: &[S]) -> bool {
    allowed.iter().any(|root| {
        let root = root.as_ref();
        path == root || path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
    })
}

const WARNING_HEAD: [&str; 5] = [
    "=== ⚠ 위임 범위 밖 변경 ===",
    "위임 범위 밖 변경이 감지되었습니다. 차단하지 않으며 PM이 격리/복원/수용을 판정해야 합니다.",
    "  · gitignored 산출물(.project_manager/.local 등)은 git status 입력에 없어 판정 대상이 아닙니다.",
    "  · 위임 시간창 기준이라 다른 터미널/도구가 만든 변경도 섞일 수 있습니다.",
    "  · 판정 범위는 이 git repo(toplevel) 안입니다 — 그 밖/중첩 repo 안의 변경은 보이지 않습니다.",
];

/// `format_warning` — 범위 밖 경로의 경고 글(정렬·겹침 제거). 빈 목록이면 빈 글.
pub fn format_warning<S: AsRef<str>>(paths: &[S]) -> String {
    let unique: BTreeSet<&str> = paths.iter().map(AsRef::as_ref).collect();
    if unique.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = WARNING_HEAD.iter().map(|line| line.to_string()).collect();
    lines.extend(unique.iter().map(|path| format!("  - {path}")));
    lines.join("\n")
}

/// `_TICKET_ID_UNSAFE.search` — 티켓 id 에 glob 메타 글자나 경로 구분자가 있는가.
pub fn ticket_id_is_unsafe(ticket: &str) -> bool {
    ticket.contains(['*', '?', '[', ']', '/', '\\'])
}

/// `HASH_BATCH_SIZE` — `git hash-object` 한 번에 넘기는 경로 수.
pub const HASH_BATCH_SIZE: usize = 100;
/// `HASH_MAX_FILE_BYTES` — 내용 해시를 재는 파일 크기 상한(넘는 파일은 상태 코드로만 본다).
pub const HASH_MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;

/// `DelegateScopeError` — 범위 감시의 판정 입력을 만들지 못한 실패(작업 폴더 뿌리, git 상태, 티켓 touches). 받는 쪽은 엔진 오류로 끝낸다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegateScopeError {
    message: String,
}

impl DelegateScopeError {
    pub const TYPE_NAME: &'static str = "DelegateScopeError";

    pub fn new(message: impl Into<String>) -> Self {
        DelegateScopeError { message: message.into() }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for DelegateScopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<DelegateScopeError> for crate::exit::EngineError {
    fn from(error: DelegateScopeError) -> Self {
        crate::exit::EngineError::new(DelegateScopeError::TYPE_NAME, error.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(code: &str, path: &str) -> StatusEntry {
        StatusEntry { code: code.to_string(), path: path.to_string() }
    }

    /// Python `test_delegate_scope.py::test_rename_two_token_consumption_has_no_phantom_entry`.
    #[test]
    fn porcelain_z_rename_keeps_source_without_phantom() {
        let entries = parse_porcelain_z("R  src/new.py\0ol d/old.py\0?? stray.txt\0");
        assert_eq!(entries, [entry("R ", "src/new.py"), entry("R ", "ol d/old.py"), entry("??", "stray.txt")]);
        // 비 ASCII 상태 줄은 글자 경계로 자른다.
        assert_eq!(parse_porcelain_z("AM 한글.py\0"), [entry("AM", "한글.py")]);
    }

    /// Python `test_delegate_scope.py::test_porcelain_v2_mode_parsing_shapes`.
    #[test]
    fn porcelain_v2_modes_shapes() {
        let output = "1 .M N... 100644 100644 100755 aaa bbb outside/tool.sh\0\
                      2 R. N... 100644 100644 100644 ccc ddd R100 src/new.py\0outside/old.py\0\
                      ? stray.txt\0";
        let parsed: BTreeMap<String, String> = parse_porcelain_v2_modes(output).into_iter().collect();
        assert_eq!(parsed["outside/tool.sh"], "N...:100755");
        assert_eq!(parsed["src/new.py"], "N...:100644");
        assert!(!parsed.contains_key("stray.txt"));
        assert!(!parsed.contains_key("outside/old.py"));
    }

    /// Python `test_s5_delegate_runtime.py::test_scope_tracks_rename_source_and_same_status_content_change`.
    #[test]
    fn changed_paths_track_rename_source_and_digest() {
        let paths: BTreeSet<String> = parse_porcelain_z("R  new.py\0old.py\0").into_iter().map(|e| e.path).collect();
        assert_eq!(paths, BTreeSet::from(["new.py".to_string(), "old.py".to_string()]));
        let entries = vec![entry(" M", "file.py")];
        let before = WorktreeState { entries: entries.clone(), digests: vec![("file.py".into(), "old".into())], ..Default::default() };
        let after = WorktreeState { entries, digests: vec![("file.py".into(), "new".into())], ..Default::default() };
        assert_eq!(changed_status_paths(&before, &after), ["file.py"]);
    }

    #[test]
    fn scope_error_is_an_engine_error_with_its_name_and_hash_limits() {
        let error: crate::exit::EngineError = DelegateScopeError::new("git status 실패(rc=128): /w").into();
        assert_eq!(error.lines(), ["[엔진 오류] DelegateScopeError: git status 실패(rc=128): /w"]);
        assert_eq!((HASH_BATCH_SIZE, HASH_MAX_FILE_BYTES), (100, 5_242_880));
    }
}
