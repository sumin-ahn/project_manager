//! 티켓 파일 조회·읽기·쓰기·상태 이동과 묶음 기록 읽기 (Python `infra/ticket_store.py`·`infra/cluster_store.py` 일부).
//!
//! 이 모듈의 함수는 잠금을 잡지 않는다. 쓰기와 이동은 부르는 쪽이 `board_lock` 안에서 부른다.

use crate::fnmatch::glob_names;
use crate::fs::{is_absent, is_dir, read_text, read_text_keep_newlines, write_atomic, FsError};
use crate::out::Out;
use crate::paths::{display, drafts_dir, ideas_dir, rel_to_repo, tickets_dir};
use pm_core::cluster_rules::CLUSTER_ID_PREFIX;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::prefix_rules::format_ticket_id;
use pm_core::ticket_rules::{
    parse_ticket_text, py_decimal_value, ticket_id_from_filename, ticket_id_number, ticket_prefix, TicketParseError, ID_SCAN_STATUSES,
    IDEA_STATUS_DIRS, STATUS_DIRS,
};
use pm_pycompat::pyfmt::{py_repr_str, py_rstrip, py_str, py_strip};
use regex::Regex;
use std::sync::OnceLock;
use pm_pycompat::pyyaml::{safe_dump, Value};
use std::path::{Path, PathBuf};

/// `DEFAULT_TEXT_NEWLINE` — 새 파일(개행이 없는 파일 포함)의 개행.
const DEFAULT_TEXT_NEWLINE: &str = "\n";
/// draft 격리 폴더의 상태 이름(pseudo-status).
const DRAFT_STATUS: &str = "draft";
/// Python `FileExistsError` 의 OS 번호 — Unix errno EEXIST(이 대상 OS 의 값), Windows ERROR_ALREADY_EXISTS.
#[cfg(unix)]
const ALREADY_EXISTS: i32 = crate::unix_sys::EEXIST;
#[cfg(windows)]
const ALREADY_EXISTS: i32 = 183;

#[derive(Debug)]
pub enum LoadError {
    Read(FsError),
    Parse(TicketParseError),
}

impl LoadError {
    pub fn type_name(&self) -> &'static str {
        match self {
            LoadError::Read(e) => e.type_name(),
            LoadError::Parse(e) => e.type_name(),
        }
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Read(e) => write!(f, "{e}"),
            LoadError::Parse(e) => write!(f, "{e}"),
        }
    }
}

/// `load_ticket(path)` — (머리말, 본문).
pub fn load_ticket(path: &Path) -> Result<(Value, String), LoadError> {
    let text = read_text(path).map_err(LoadError::Read)?;
    parse_ticket_text(&text, &crate::paths::display(path)).map_err(LoadError::Parse)
}

/// `load_ticket_soft` 의 판정 — (머리말 매핑, 본문), 또는 건너뛸 때 쓸 경고 글(읽기·문법 실패, 매핑이 아닌 머리말).
pub fn soft_judgment(home: &Home, path: &Path) -> Result<(Value, String), String> {
    match load_ticket(path) {
        Err(e) => Err(format!(
            "경고: 티켓을 읽지 못해 건너뜁니다 — {} ({}: {e})\n  · frontmatter YAML 문법을 확인하세요 (콜론 포함 값은 인용 필요 — title: \"a: b\").",
            rel_to_repo(home, path),
            e.type_name()
        )),
        Ok((fm, _)) if !matches!(fm, Value::Map(_)) => Err(format!(
            "경고: 티켓 frontmatter 가 매핑이 아니라 건너뜁니다 — {} ({})",
            rel_to_repo(home, path),
            fm.type_name()
        )),
        Ok(loaded) => Ok(loaded),
    }
}

/// `load_ticket_soft` — 순회용. 읽기·문법 실패와 매핑이 아닌 머리말은 경고 한 줄 뒤 None.
pub fn load_ticket_soft(home: &Home, path: &Path, out: &Out) -> Option<(Value, String)> {
    soft_judgment(home, path).map_err(|warning| out.err_line(&warning)).ok()
}

/// `_canonical_ticket_id` — 머리말 `id`(비지 않은 글)가 진실이다. 머리말을 얻지 못하면(파일이 없음, UTF-8 아님, 머리말 문법·YAML
/// 오류, 매핑이 아님) 파일 이름으로 읽는다(공통 규칙의 명시 예외, T-1105 PM 확인 5). 그 밖의 OS 읽기 실패는 엔진 오류다.
pub fn canonical_ticket_id(path: &Path) -> Result<Option<String>, EngineError> {
    let from_name = || path.file_name().and_then(|name| ticket_id_from_filename(&name.to_string_lossy()));
    match load_ticket(path) {
        Ok((fm, _)) => match fm.get("id") {
            Some(Value::Str(id)) if !id.is_empty() => Ok(Some(id.clone())),
            _ => Ok(from_name()),
        },
        Err(LoadError::Parse(_)) | Err(LoadError::Read(FsError::Decode(_))) => Ok(from_name()),
        Err(LoadError::Read(FsError::Io { error, .. })) if is_absent(&error) => Ok(from_name()),
        Err(LoadError::Read(error)) => Err(error.into()),
    }
}

/// `_ticket_search_dirs` — STATUS_DIRS 다음 draft 격리 폴더.
fn search_dirs(home: &Home) -> Vec<(String, PathBuf)> {
    let mut dirs: Vec<(String, PathBuf)> =
        STATUS_DIRS.iter().map(|s| (s.to_string(), tickets_dir(home).join(s))).collect();
    dirs.push((DRAFT_STATUS.into(), drafts_dir(home)));
    dirs
}

/// 같은 폴더 안 이름의 Python `sorted(Path 목록)` 열쇠. Python 3.12 `PurePath.__lt__` 는 `_parts_normcase` 를 비교하고,
/// Windows 는 `str(path).lower()`, 그 밖은 `str(path)` 그대로다 — 같은 폴더 안에서는 이름의 소문자 글(Windows)이나
/// 이름 글(그 밖)의 코드 포인트 순이 된다. `os` 는 판정할 경로 규칙이다(Linux 에서도 Windows 규칙을 시험한다).
/// 글자열로 정렬하는 Python 자리(`key=item.name`, `as_posix()`, `sorted(글 목록)`)에는 쓰지 않는다.
pub fn name_order(os: Os, name: &str) -> String {
    match os {
        Os::Windows => name.to_lowercase(),
        Os::Other => name.to_string(),
    }
}

/// 파이썬 `sorted(Path(dir).glob(pattern))` — 이름 순서 열쇠로 정렬한다(같은 열쇠는 디렉터리 읽기 순서).
pub fn sorted_glob(dir: &Path, pattern: &str) -> Result<Vec<PathBuf>, EngineError> {
    let mut names = glob_names(dir, pattern)?;
    names.sort_by_key(|name| name_order(Os::CURRENT, name));
    Ok(names.into_iter().map(|n| dir.join(n)).collect())
}

/// `find_ticket_exact`.
pub fn find_ticket_exact(home: &Home, tid: &str) -> Result<Option<(String, PathBuf)>, EngineError> {
    for (status, dir) in search_dirs(home) {
        for path in sorted_glob(&dir, &format!("{tid}-*.md"))? {
            if canonical_ticket_id(&path)?.as_deref() == Some(tid) {
                return Ok(Some((status, path)));
            }
        }
    }
    Ok(None)
}

/// `find_ticket` 실패 — 티켓 없음(Python `FileNotFoundError`, 인자 오류로 끝난다)과 엔진 오류.
#[derive(Debug)]
pub enum FindTicketError {
    NotFound(String),
    Engine(EngineError),
}

impl From<EngineError> for FindTicketError {
    fn from(error: EngineError) -> Self {
        FindTicketError::Engine(error)
    }
}

/// `find_item(base_dir, statuses, item_id)` — 상태마다 `{item_id}-*.md` 의 첫 이름(정렬 없음, 디렉터리 읽기 순서).
/// 없으면 None(Python 의 `FileNotFoundError` 글은 부르는 쪽이 만든다).
pub fn find_item(base_dir: &Path, statuses: &[&str], item_id: &str) -> Result<Option<(String, PathBuf)>, EngineError> {
    let pattern = format!("{item_id}-*.md");
    for status in statuses {
        let dir = base_dir.join(status);
        if let Some(first) = glob_names(&dir, &pattern)?.into_iter().next() {
            return Ok(Some((status.to_string(), dir.join(first))));
        }
    }
    Ok(None)
}

/// `find_ticket` — 정확 일치 우선, 없으면 상태 폴더의 첫 매칭 대체(경고), 그다음 draft.
pub fn find_ticket(home: &Home, tid: &str, out: &Out) -> Result<(String, PathBuf), FindTicketError> {
    if let Some(found) = find_ticket_exact(home, tid)? {
        return Ok(found);
    }
    let found = match find_item(&tickets_dir(home), &STATUS_DIRS, tid)? {
        Some(found) => found,
        None => match glob_names(&drafts_dir(home), &format!("{tid}-*.md"))?.into_iter().next() {
            Some(first) => (DRAFT_STATUS.to_string(), drafts_dir(home).join(first)),
            None => return Err(FindTicketError::NotFound(format!("ticket not found: {tid}"))),
        },
    };
    if let Some(canonical) = canonical_ticket_id(&found.1)? {
        if canonical != tid {
            out.err_line(&format!(
                "⚠ 정확 일치 티켓 없음 — {} (canonical {canonical}) 로 대체",
                found.1.file_name().expect("glob 이 돌려준 이름").to_string_lossy()
            ));
        }
    }
    Ok(found)
}

/// `_near_miss_ticket_ids` — `{tid}-*.md` 로 잡히나 canonical ID 가 다른 티켓들의 ID(처음 나온 순서). 읽기 실패는 올린다.
pub fn near_miss_ticket_ids(home: &Home, tid: &str) -> Result<Vec<String>, EngineError> {
    let mut near: Vec<String> = Vec::new();
    for (_, dir) in search_dirs(home) {
        for path in sorted_glob(&dir, &format!("{tid}-*.md"))? {
            if let Some(canonical) = canonical_ticket_id(&path)? {
                if canonical != tid && !near.contains(&canonical) {
                    near.push(canonical);
                }
            }
        }
    }
    Ok(near)
}

/// `find_ticket_for_mutation` — 상태를 바꾸는 명령의 조회. canonical ID 정확 일치만.
pub fn find_ticket_for_mutation(home: &Home, tid: &str) -> Result<(String, PathBuf), FindTicketError> {
    if let Some(found) = find_ticket_exact(home, tid)? {
        return Ok(found);
    }
    let near = near_miss_ticket_ids(home, tid)?;
    let hint = if near.is_empty() {
        String::new()
    } else {
        format!(" — 같은 번호로 시작하는 티켓은 있으나 canonical ID 가 다르다: {} (정확한 ID 로 다시 호출하라)", near.join(", "))
    };
    Err(FindTicketError::NotFound(format!("ticket not found: {tid}{hint}")))
}

/// `_dominant_newline` — 다수결, 같으면 첫 등장, 개행이 없으면 `default`. 외톨이 CR 은 세지 않는다.
pub fn dominant_newline(text: &str, default: &'static str) -> &'static str {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    if crlf == 0 && lf == 0 {
        return default;
    }
    if crlf != lf {
        return if crlf > lf { "\r\n" } else { "\n" };
    }
    match text.find('\n') {
        Some(first) if first > 0 && text.as_bytes()[first - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

/// `ticket_newline` — 그 파일의 지배 개행. 파일이 없으면(중간이 폴더 아님 포함) LF, 그 밖의 읽기 실패와 UTF-8 아님은 오류.
pub fn ticket_newline(path: &Path) -> Result<&'static str, FsError> {
    match read_text_keep_newlines(path) {
        Ok(text) => Ok(dominant_newline(&text, DEFAULT_TEXT_NEWLINE)),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(DEFAULT_TEXT_NEWLINE),
        Err(error) => Err(error),
    }
}

/// `_ticket_document` — 머리말 직렬화 + 본문을 그 파일의 개행 표기로.
pub fn ticket_document(fm: &Value, body: &str, newline: &str) -> String {
    let dumped = safe_dump(fm);
    let doc = format!("---\n{}\n---\n{body}", py_rstrip(&dumped));
    if newline == "\n" { doc } else { doc.replace('\n', newline) }
}

/// `dump_ticket`·`dump_ticket_atomic` — 부모 폴더를 만들고 그 파일의 개행 표기로 원자 교체한다(`파일이름.tmp` 에 다 쓰고 바꿔
/// 끼운다). `path` 는 절대 경로다. 개행을 정하지 못하면 쓰기 전에 오류이고 파일은 그대로다.
pub fn dump_ticket(path: &Path, fm: &Value, body: &str) -> Result<(), FsError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    let doc = ticket_document(fm, body, ticket_newline(path)?);
    write_atomic(path, doc.as_bytes())
}

/// `move_item(base_dir, src, dst_status)` — 형제 상태 폴더로 이름을 바꿔 옮긴다. 대상 이름이 이미 있으면(대소문자만 다른 이름을
/// 같게 보는 파일 시스템 포함) 모든 OS 에서 `FileExistsError` 로 거절하고 두 파일을 건드리지 않는다(Python 판은 Linux·macOS 에서 덮는다).
/// 원본과 대상이 같은 경로여도 거절한다. Unix 의 한계: 확인과 이름 바꾸기가 따로라, board 잠금 밖의 쓰기가 그 사이에 같은 이름을
/// 만들면 덮인다(Windows 는 다른 경로면 OS 호출 하나).
pub fn move_item(base_dir: &Path, src: &Path, dst_status: &str) -> Result<PathBuf, FsError> {
    let dst_dir = base_dir.join(dst_status);
    std::fs::create_dir_all(&dst_dir).map_err(|error| FsError::io(error, &dst_dir))?;
    let dst = dst_dir.join(src.file_name().expect("항목 경로는 파일 이름으로 끝난다"));
    rename_refusing_existing(src, &dst)?;
    Ok(dst)
}

fn move_error(error: std::io::Error, src: &Path, dst: &Path) -> FsError {
    FsError::Io { error, path: Some(display(src)), path2: Some(display(dst)) }
}

/// 대상을 확인한 뒤 이름을 바꾼다(대상이 있으면 `FileExistsError`).
fn rename_after_check(src: &Path, dst: &Path) -> Result<(), FsError> {
    match std::fs::symlink_metadata(dst) {
        Ok(_) => return Err(move_error(std::io::Error::from_raw_os_error(ALREADY_EXISTS), src, dst)),
        Err(error) if is_absent(&error) => {}
        Err(error) => return Err(FsError::io(error, dst)),
    }
    std::fs::rename(src, dst).map_err(|error| move_error(error, src, dst))
}

/// Windows — 받은 두 경로 값이 같으면 확인 뒤 이름 바꾸기(덮일 다른 파일이 없다), 다르면 확인과 이동이 OS 호출 하나다
/// (대상이 있으면 `[WinError 183]`). 대소문자나 표기만 다른 같은 파일은 OS 호출로 가고 결과는 Python Windows `os.rename` 과 같다.
#[cfg(windows)]
pub(crate) fn rename_refusing_existing(src: &Path, dst: &Path) -> Result<(), FsError> {
    if src == dst {
        return rename_after_check(src, dst);
    }
    crate::fs::rename_no_replace(src, dst).map_err(|error| move_error(error, src, dst))
}

#[cfg(not(windows))]
pub(crate) fn rename_refusing_existing(src: &Path, dst: &Path) -> Result<(), FsError> {
    rename_after_check(src, dst)
}

/// `move_ticket(home, src, dst_status)`.
pub fn move_ticket(home: &Home, src: &Path, dst_status: &str) -> Result<PathBuf, FsError> {
    move_item(&tickets_dir(home), src, dst_status)
}

/// `move_idea(home, src, dst_status)` — idea 상태 폴더로 옮긴다(잠금 없음, Python 과 같다).
pub fn move_idea(home: &Home, src: &Path, dst_status: &str) -> Result<PathBuf, FsError> {
    move_item(&ideas_dir(home), src, dst_status)
}

/// `find_idea(home, iid)` — `(상태, 경로)`, 없으면 None(부르는 쪽이 `idea not found: {iid}` 를 낸다).
pub fn find_idea(home: &Home, iid: &str) -> Result<Option<(String, PathBuf)>, EngineError> {
    find_item(&ideas_dir(home), &IDEA_STATUS_DIRS, iid)
}

/// `_issued_ticket_id(home, path, fm)` 의 판정 — 머리말 `id`(Python `str(값).strip()`)가 ID 문법이면 그 값, 아니면(없음, 읽지 못함,
/// 문법 밖) 파일 이름의 ID. `fm` 이 None 이면 머리말을 얻지 못한 파일이다.
pub fn issued_id_from(path: &Path, fm: Option<&Value>) -> Result<Option<String>, EngineError> {
    let raw = fm.and_then(|fm| fm.get("id")).filter(|value| **value != Value::Null);
    let mut tid = raw.map(|value| py_strip(&py_str(value)).to_string()).unwrap_or_default();
    if !tid.is_empty() && ticket_id_number(&tid)?.is_none() {
        tid.clear();
    }
    if !tid.is_empty() {
        return Ok(Some(tid));
    }
    Ok(path.file_name().and_then(|name| ticket_id_from_filename(&name.to_string_lossy())))
}

/// `_issued_ticket_id(home, path)` — 머리말을 `load_ticket_soft` 로 읽는다(못 읽으면 경고 한 줄 뒤 파일 이름).
pub fn issued_ticket_id(home: &Home, path: &Path, out: &Out) -> Result<Option<String>, EngineError> {
    let loaded = load_ticket_soft(home, path, out);
    issued_id_from(path, loaded.as_ref().map(|(fm, _)| fm))
}

/// 이름 머리의 `\d+` 를 Python `int` 로 읽는다(u64 를 넘으면 `OverflowError` 엔진 오류, Rust 판만).
fn leading_number(name: &str, digits: &str) -> Result<u64, EngineError> {
    let mut number: u64 = 0;
    for c in digits.chars() {
        let digit = py_decimal_value(c).expect("정규식이 고른 숫자");
        number = number.checked_mul(10).and_then(|n| n.checked_add(u64::from(digit))).ok_or_else(|| {
            EngineError::new("OverflowError", format!("파일 이름의 번호가 u64 범위를 넘는다: {}", py_repr_str(name)))
        })?;
    }
    Ok(number)
}

/// `next_numeric_id(base_dir, statuses, glob_pat, id_re)` — 상태 폴더마다 `glob` 에 걸린 파일 이름 머리를 `id_re`(`re.match`)로 읽어
/// 가장 큰 값 + 1.
pub fn next_numeric_id(base_dir: &Path, statuses: &[&str], glob_pattern: &str, id_re: &Regex) -> Result<u64, EngineError> {
    let mut max_id: u64 = 0;
    for status in statuses {
        for name in glob_names(&base_dir.join(status), glob_pattern)? {
            if let Some(found) = id_re.captures(&name) {
                max_id = max_id.max(leading_number(&name, &found[1])?);
            }
        }
    }
    max_id.checked_add(1).ok_or_else(|| EngineError::new("OverflowError", "다음 번호가 u64 범위를 넘는다".to_string()))
}

fn legacy_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^T-(\d+)-").expect("티켓 이름 번호 정규식"))
}

fn idea_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d+)-").expect("idea 이름 번호 정규식"))
}

/// `_next_prefixed_id(home, prefix)` — 발행 ID 의 접두를 대소문자 접어 같은 시리즈의 최대 번호 + 1. 정본 대소문자는 가장 낮은
/// `(번호, ID)` 티켓의 것이고 시리즈가 없으면 입력 표기다.
pub fn next_prefixed_id(home: &Home, out: &Out, prefix: &str) -> Result<String, EngineError> {
    let fold = prefix.to_lowercase();
    let mut max_num: u64 = 0;
    let mut lowest: Option<(u64, String)> = None;
    for status in ID_SCAN_STATUSES {
        let dir = tickets_dir(home).join(status);
        for name in glob_names(&dir, "T-*.md")? {
            let Some(tid) = issued_ticket_id(home, &dir.join(&name), out)? else { continue };
            let Some(tid_prefix) = ticket_prefix(&tid) else { continue };
            if tid_prefix.to_lowercase() != fold {
                continue;
            }
            let Some(num) = ticket_id_number(&tid)? else { continue };
            max_num = max_num.max(num);
            if lowest.as_ref().is_none_or(|current| (num, &tid) < (current.0, &current.1)) {
                lowest = Some((num, tid));
            }
        }
    }
    let canonical = match &lowest {
        Some((_, tid)) => ticket_prefix(tid).expect("접두를 가진 ID"),
        None => prefix.to_string(),
    };
    let next = max_num.checked_add(1).ok_or_else(|| EngineError::new("OverflowError", "다음 번호가 u64 범위를 넘는다".to_string()))?;
    Ok(format_ticket_id(Some(&canonical), next))
}

/// `_next_id(home, prefix)` — 접두가 있으면 그 시리즈, 없으면 파일 이름 `T-(\d+)-` 의 최대 + 1 을 `T-NNNN` 으로.
pub fn next_id(home: &Home, out: &Out, prefix: Option<&str>) -> Result<String, EngineError> {
    match prefix.filter(|p| !p.is_empty()) {
        Some(prefix) => next_prefixed_id(home, out, prefix),
        None => Ok(format_ticket_id(None, next_numeric_id(&tickets_dir(home), &ID_SCAN_STATUSES, "T-*.md", legacy_name_re())?)),
    }
}

/// `_next_idea_id(home)` — idea 파일 이름 `(\d+)-` 의 최대 + 1 을 네 자리로.
pub fn next_idea_id(home: &Home) -> Result<String, EngineError> {
    let n = next_numeric_id(&ideas_dir(home), &IDEA_STATUS_DIRS, "[0-9]*.md", idea_name_re())?;
    Ok(format!("{n:04}"))
}

/// `CLUSTERS_DIRNAME`.
pub const CLUSTERS_DIRNAME: &str = "clusters";

/// `clusters_dir(home)` — `tickets/clusters`.
pub fn clusters_dir(home: &Home) -> PathBuf {
    tickets_dir(home).join(CLUSTERS_DIRNAME)
}

/// `cluster_tickets(fm)` — 묶음 기록의 멤버 목록. 글 하나면 1건, 목록이면 원소, 그 밖은 빈 목록이고, `str(원소).strip()` 이 빈
/// 것은 뺀다.
pub fn cluster_tickets(fm: &Value) -> Vec<String> {
    let items: Vec<&Value> = match fm.get("tickets") {
        Some(raw @ Value::Str(_)) => vec![raw],
        Some(Value::Seq(items)) => items.iter().collect(),
        _ => Vec::new(),
    };
    items.into_iter().map(|item| py_strip(&py_str(item)).to_string()).filter(|text| !text.is_empty()).collect()
}

/// `all_clusters(home)` — 묶음 기록 전체(이름 순서). 손상 파일은 경고 한 줄 뒤 빠지고, id 가 빈 기록도 빠진다.
/// 폴더가 없으면 빈 목록이고 폴더 확인·읽기의 그 밖의 OS 오류는 엔진 오류다.
pub fn all_clusters(home: &Home, out: &Out) -> Result<Vec<Value>, EngineError> {
    let directory = clusters_dir(home);
    if !is_dir(&directory)? {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for path in sorted_glob(&directory, &format!("{CLUSTER_ID_PREFIX}*.md"))? {
        let Some((fm, _)) = load_ticket_soft(home, &path, out) else { continue };
        let id = match fm.get("id") {
            Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
            _ => String::new(),
        };
        if !id.is_empty() {
            found.push(fm);
        }
    }
    Ok(found)
}

/// 머리말이 매핑인지 — 아니면 변경 없이 엔진 오류(다른 동작 2). 쓰는 명령과 `tier-signals` 가 `load_ticket` 바로 뒤에 부른다.
pub fn require_mapping(home: &Home, path: &Path, fm: &Value) -> Result<(), EngineError> {
    if matches!(fm, Value::Map(_)) {
        return Ok(());
    }
    Err(EngineError::new(
        "TypeError",
        format!("티켓 frontmatter 가 매핑이 아닙니다 — {} ({})", rel_to_repo(home, path), fm.type_name()),
    ))
}

/// `load_ticket` 의 읽기·문법 실패를 엔진 오류로(Python 이 잡지 않는 예외).
pub fn load_error(error: LoadError) -> EngineError {
    match error {
        LoadError::Read(error) => error.into(),
        other => EngineError::new(other.type_name(), other.to_string()),
    }
}

/// `load_ticket` 뒤 매핑 확인까지 — 쓰는 명령과 `tier-signals` 의 엄격 읽기.
pub fn load_ticket_mapping(home: &Home, path: &Path) -> Result<(Value, String), EngineError> {
    let (fm, body) = load_ticket(path).map_err(load_error)?;
    require_mapping(home, path, &fm)?;
    Ok((fm, body))
}

/// `cluster_record_path(home, cluster)` — 이름·id 어느 표기로 불러도 같은 파일.
pub fn cluster_record_path(home: &Home, cluster: &str) -> PathBuf {
    clusters_dir(home).join(format!("{}.md", pm_core::cluster_rules::cluster_id_for_name(cluster)))
}

/// `load_cluster(home, cluster)` — 파일이 아니면 None(엄격 판정), 손상은 경고 한 줄 뒤 None.
pub fn load_cluster(home: &Home, cluster: &str, out: &Out) -> Result<Option<Value>, EngineError> {
    let path = cluster_record_path(home, cluster);
    if !crate::fs::is_file(&path)? {
        return Ok(None);
    }
    Ok(load_ticket_soft(home, &path, out).map(|(fm, _)| fm))
}

/// `all_clusters_strict(home)` — 묶음 기록 전체, 또는 판독 불능 사유(손상·id 없음은 정지 사유). 폴더가 없으면 빈 목록.
pub fn all_clusters_strict(home: &Home, out: &Out) -> Result<Result<Vec<Value>, String>, EngineError> {
    let directory = clusters_dir(home);
    if !is_dir(&directory)? {
        return Ok(Ok(Vec::new()));
    }
    let mut found = Vec::new();
    for path in sorted_glob(&directory, &format!("{CLUSTER_ID_PREFIX}*.md"))? {
        let Some((fm, _)) = load_ticket_soft(home, &path, out) else {
            return Ok(Err(format!(
                "묶음 기록 파일을 읽지 못했다: {} — 귀속 유일성을 전수 확인할 수 없어 정지한다(묶음 기록 파일을 고친 뒤 다시 실행하라)",
                rel_to_repo(home, &path)
            )));
        };
        if record_id(&fm).is_empty() {
            return Ok(Err(format!(
                "묶음 기록 파일에 id 선언이 없다: {} — 귀속 유일성을 전수 확인할 수 없어 정지한다(묶음 기록 파일을 고친 뒤 다시 실행하라)",
                rel_to_repo(home, &path)
            )));
        }
        found.push(fm);
    }
    Ok(Ok(found))
}

/// `str(fm.get('id') or '').strip()`.
pub fn record_id(fm: &Value) -> String {
    match fm.get("id") {
        Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
        _ => String::new(),
    }
}

/// `_cluster_of_record(home, tid)` — 묶음 기록 파일이 이 티켓을 멤버로 담은 첫 기록의 id.
pub fn cluster_of_record(home: &Home, tid: &str, out: &Out) -> Result<Option<String>, EngineError> {
    for fm in all_clusters(home, out)? {
        if cluster_tickets(&fm).iter().any(|member| member == tid) {
            let id = record_id(&fm);
            return Ok((!id.is_empty()).then_some(id));
        }
    }
    Ok(None)
}

/// `dump_cluster(home, fm)` — 키 선언 순서로 본문 없이 쓴다. 기록 경로를 돌려준다.
pub fn dump_cluster(home: &Home, fm: &Value) -> Result<PathBuf, FsError> {
    let Value::Map(entries) = fm else { panic!("묶음 기록 머리말은 매핑이다(부르는 쪽이 만든다)") };
    let mut ordered: Vec<(Value, Value)> = pm_core::cluster_rules::CLUSTER_RECORD_KEYS
        .iter()
        .map(|key| (Value::Str(key.to_string()), fm.get(key).cloned().unwrap_or(Value::Null)))
        .collect();
    for (key, value) in entries {
        if !ordered.iter().any(|(name, _)| name == key) {
            ordered.push((key.clone(), value.clone()));
        }
    }
    let ordered = Value::Map(ordered);
    let id = match ordered.get("id") {
        Some(value) if value.truthy() => py_str(value),
        _ => String::new(),
    };
    let path = cluster_record_path(home, &id);
    dump_ticket(&path, &ordered, "")?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::out::{Encoding, Out, Sink};
    use crate::paths::home_at;
    use crate::tempdir::TempDir;
    use std::cell::RefCell;
    use std::io::Write;
    use std::rc::Rc;

    fn seed(home: &Home, status: &str, name: &str, text: &str) -> PathBuf {
        let p = tickets_dir(home).join(status).join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    fn quiet() -> Out {
        let memory = |terminal| Sink { writer: Box::new(Vec::new()), terminal, encoding: Encoding::Utf8 };
        Out::new(memory(false), memory(false))
    }

    #[derive(Clone, Default)]
    struct Memory(Rc<RefCell<Vec<u8>>>);

    impl Write for Memory {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn capture() -> (Out, Memory) {
        let memory = Memory::default();
        let sink = |writer: Box<dyn Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
        (Out::new(sink(Box::new(std::io::sink())), sink(Box::new(memory.clone()))), memory)
    }

    /// `make_home` — board 분리 홈(`.project_manager/board/tickets/open`).
    fn board_home(root: &Path) -> Home {
        std::fs::create_dir_all(root.join(".project_manager/board/tickets/open")).unwrap();
        home_at(root, None, None).unwrap()
    }

    fn map(pairs: &[(&str, Value)]) -> Value {
        Value::Map(pairs.iter().map(|(k, v)| (Value::Str(k.to_string()), v.clone())).collect())
    }

    fn s(text: &str) -> Value {
        Value::Str(text.into())
    }

    #[test]
    fn exact_lookup_prefers_frontmatter_id_over_prefix_glob() {
        let d = TempDir::new();
        let home = home_at(d.path(), None, None).unwrap();
        std::fs::create_dir_all(tickets_dir(&home)).unwrap();
        seed(&home, "open", "T-0036-001-x.md", "---\nid: T-0036-001\n---\n");
        let real = seed(&home, "done", "T-0036-y.md", "---\nid: T-0036\n---\n");
        assert_eq!(find_ticket_exact(&home, "T-0036").unwrap(), Some(("done".into(), real)));
        assert!(matches!(find_ticket(&home, "T-9999", &quiet()), Err(FindTicketError::NotFound(m)) if m == "ticket not found: T-9999"));
    }

    #[test]
    fn dump_keeps_file_newline_and_roundtrips() {
        let d = TempDir::new();
        let p = d.path().join("T-1-x.md");
        std::fs::write(&p, "---\r\nid: T-1\r\ntags:\r\n- a\r\n---\r\n본문\r\n").unwrap();
        let (fm, body) = load_ticket(&p).unwrap();
        dump_ticket(&p, &fm, &body).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "---\r\nid: T-1\r\ntags:\r\n- a\r\n---\r\n본문\r\n");
        let fresh = d.path().join("new/T-2-x.md");
        dump_ticket(&fresh, &fm, "b\n").unwrap();
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "---\nid: T-1\ntags:\n- a\n---\nb\n");
    }

    #[test]
    fn dominant_newline_rules() {
        assert_eq!(dominant_newline("a", "\n"), "\n");
        assert_eq!(dominant_newline("a\r\nb\r\nc\n", "\n"), "\r\n");
        assert_eq!(dominant_newline("a\r\nb\n", "\n"), "\r\n");
        assert_eq!(dominant_newline("a\nb\r\n", "\n"), "\n");
        assert_eq!(dominant_newline("a\rb\r", "\n"), "\n");
    }

    // ── test_s4b_ticket_package.py (옮김 3) ──

    #[test]
    fn ticket_write_preserves_crlf_and_body() {
        let d = TempDir::new();
        let path = d.path().join("T-0001.md");
        std::fs::write(&path, b"---\r\nid: T-0001\r\n---\r\nbody\r\n").unwrap();
        let (fm, _) = load_ticket(&path).unwrap();
        dump_ticket(&path, &fm, "body\nnext\n").unwrap();
        let raw = String::from_utf8(std::fs::read(&path).unwrap()).unwrap();
        assert!(raw.contains("\r\nbody\r\nnext\r\n"), "{raw:?}");
        assert!(!raw.replace("\r\n", "").contains('\n'), "{raw:?}");
    }

    #[test]
    fn ticket_lookup_does_not_mix_homes() {
        let d = TempDir::new();
        let (a, b) = (board_home(&d.path().join("a")), board_home(&d.path().join("b")));
        let pa = a.board_root.join("tickets/open/T-0042-a.md");
        let pb = b.board_root.join("tickets/open/T-0042-b.md");
        dump_ticket(&pa, &map(&[("id", s("T-0042"))]), "A").unwrap();
        dump_ticket(&pb, &map(&[("id", s("T-0042"))]), "B").unwrap();
        assert_eq!(find_ticket_for_mutation(&a, "T-0042").unwrap().1, pa);
        assert_eq!(find_ticket_for_mutation(&b, "T-0042").unwrap().1, pb);
    }

    #[test]
    fn ticket_with_bom_loads_like_plain_ticket() {
        let d = TempDir::new();
        let text = "---\nid: T-0001\ntitle: x\nstatus: open\n---\n# T-0001 x\n\n본문\n";
        let plain = d.path().join("T-0001-plain.md");
        std::fs::write(&plain, text).unwrap();
        let bom = d.path().join("T-0001-bom.md");
        let raw = [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat();
        std::fs::write(&bom, &raw).unwrap();
        assert_eq!(load_ticket(&bom).unwrap(), load_ticket(&plain).unwrap());
        assert_eq!(std::fs::read(&bom).unwrap(), raw);
    }

    // ── 쓰기 ──

    #[test]
    fn dump_replaces_the_file_instead_of_writing_in_place() {
        let d = TempDir::new();
        let p = d.path().join("T-1-x.md");
        std::fs::write(&p, "---\nid: T-1\n---\nold\n").unwrap();
        let other = d.path().join("other-name.md");
        std::fs::hard_link(&p, &other).unwrap();
        let (fm, _) = load_ticket(&p).unwrap();
        dump_ticket(&p, &fm, "new\n").unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "---\nid: T-1\n---\nold\n", "옛 내용을 가진 링크는 그대로다");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "---\nid: T-1\n---\nnew\n");
        assert!(!d.path().join("T-1-x.md.tmp").exists(), "임시 파일이 남지 않는다");
    }

    #[test]
    fn newline_of_missing_folder_and_undecodable_files() {
        let d = TempDir::new();
        assert_eq!(ticket_newline(&d.path().join("absent.md")).unwrap(), "\n");
        std::fs::write(d.path().join("file"), "x").unwrap();
        assert_eq!(ticket_newline(&d.path().join("file/x.md")).unwrap(), "\n", "중간이 파일");
        let folder = d.path().join("dir.md");
        std::fs::create_dir(&folder).unwrap();
        let error = ticket_newline(&folder).unwrap_err();
        assert_eq!(error.type_name(), if cfg!(windows) { "PermissionError" } else { "IsADirectoryError" });
        // UTF-8 이 아닌 파일은 덮어쓰지 않는다(Python 판은 LF 로 보고 쓴다, 다른 동작 11).
        let broken = d.path().join("T-3-x.md");
        std::fs::write(&broken, b"---\nid: T-3\n---\n\xff\n").unwrap();
        let error = dump_ticket(&broken, &map(&[("id", s("T-3"))]), "b\n").unwrap_err();
        assert_eq!(error.type_name(), "UnicodeDecodeError");
        assert_eq!(std::fs::read(&broken).unwrap(), b"---\nid: T-3\n---\n\xff\n");
        assert!(!d.path().join("T-3-x.md.tmp").exists());
    }

    #[test]
    fn crlf_and_korean_names_roundtrip() {
        let d = TempDir::new();
        let p = d.path().join("T-0004-한글 제목.md");
        std::fs::write(&p, "---\r\nid: T-0004\r\ntitle: 가\r\n---\r\n본문\r\n").unwrap();
        let (fm, body) = load_ticket(&p).unwrap();
        dump_ticket(&p, &fm, &format!("{body}추가\n")).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), "---\r\nid: T-0004\r\ntitle: 가\r\n---\r\n본문\r\n추가\r\n".as_bytes());
    }

    // ── 조회 ──

    #[test]
    fn canonical_id_falls_back_to_the_file_name_only_for_content_failures() {
        let d = TempDir::new();
        let cases: [(&str, &[u8]); 5] = [
            ("T-0001-a.md", b"\xff\xfe"),
            ("T-0002-b.md", b"no frontmatter\n"),
            ("T-0003-c.md", b"---\ntitle: \"broken: \n---\n"),
            ("T-0004-d.md", b"---\n- a\n- b\n---\n"),
            ("T-0005-e.md", b"---\nid: 7\n---\n"),
        ];
        for (name, bytes) in cases {
            std::fs::write(d.path().join(name), bytes).unwrap();
            let expected = name.split('-').take(2).collect::<Vec<_>>().join("-");
            assert_eq!(canonical_ticket_id(&d.path().join(name)).unwrap(), Some(expected), "{name}");
        }
        assert_eq!(canonical_ticket_id(&d.path().join("T-0009-absent.md")).unwrap().as_deref(), Some("T-0009"));
        std::fs::write(d.path().join("T-0006-f.md"), "---\nid: T-0006-001\n---\n").unwrap();
        assert_eq!(canonical_ticket_id(&d.path().join("T-0006-f.md")).unwrap().as_deref(), Some("T-0006-001"));
        // 폴더 자리는 엔진 오류다(Python 판은 파일 이름으로 접는다, 다른 동작 12).
        std::fs::create_dir(d.path().join("T-0007-dir.md")).unwrap();
        let error = canonical_ticket_id(&d.path().join("T-0007-dir.md")).unwrap_err();
        assert_eq!(error.kind, if cfg!(windows) { "PermissionError" } else { "IsADirectoryError" });
    }

    #[test]
    fn folder_in_place_stops_lookup_with_an_engine_error() {
        let d = TempDir::new();
        let home = board_home(d.path());
        std::fs::create_dir_all(tickets_dir(&home).join("open/T-0002-001-x.md")).unwrap();
        assert!(matches!(find_ticket(&home, "T-0002", &quiet()), Err(FindTicketError::Engine(_))));
        assert!(near_miss_ticket_ids(&home, "T-0002").is_err());
    }

    #[test]
    fn mutation_lookup_names_near_misses() {
        let d = TempDir::new();
        let home = board_home(d.path());
        seed(&home, "open", "T-0036-002-b.md", "---\nid: T-0036-002\n---\n");
        seed(&home, "done", "T-0036-001-a.md", "---\nid: T-0036-001\n---\n");
        seed(&home, "open", "T-0036-001-z.md", "---\nid: T-0036-001\n---\n");
        let Err(FindTicketError::NotFound(text)) = find_ticket_for_mutation(&home, "T-0036") else { panic!("없음이어야 한다") };
        assert_eq!(
            text,
            "ticket not found: T-0036 — 같은 번호로 시작하는 티켓은 있으나 canonical ID 가 다르다: T-0036-001, T-0036-002 (정확한 ID 로 다시 호출하라)"
        );
        assert_eq!(near_miss_ticket_ids(&home, "T-0036").unwrap(), ["T-0036-001", "T-0036-002"]);
        let Err(FindTicketError::NotFound(text)) = find_ticket_for_mutation(&home, "T-0099") else { panic!() };
        assert_eq!(text, "ticket not found: T-0099");
        // 읽기 조회는 대체 매칭을 경고와 함께 돌려준다.
        let (out, memory) = capture();
        let (status, path) = find_ticket(&home, "T-0036", &out).unwrap();
        out.finish().unwrap();
        assert_eq!(status, "open");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let canonical = canonical_ticket_id(&path).unwrap().unwrap();
        assert_eq!(String::from_utf8(memory.0.borrow().clone()).unwrap(),
                   format!("⚠ 정확 일치 티켓 없음 — {name} (canonical {canonical}) 로 대체\n"));
    }

    #[test]
    fn find_item_and_draft_fallback() {
        let d = TempDir::new();
        let home = board_home(d.path());
        assert_eq!(find_item(&tickets_dir(&home), &["open", "done"], "T-1").unwrap(), None);
        let blocked = seed(&home, "blocked", "T-1-x.md", "---\nid: T-1\n---\n");
        assert_eq!(find_item(&tickets_dir(&home), &["open", "blocked"], "T-1").unwrap(), Some(("blocked".into(), blocked)));
        let draft = seed(&home, ".drafts", "T-2-x.md", "---\ntitle: 초안\n---\n");
        assert_eq!(find_ticket(&home, "T-2", &quiet()).unwrap(), ("draft".into(), draft));
    }

    // ── 상태 이동 ──

    #[test]
    fn move_refuses_an_existing_destination() {
        let d = TempDir::new();
        let root = d.path();
        std::fs::create_dir_all(root.join("open")).unwrap();
        std::fs::create_dir_all(root.join("claimed")).unwrap();
        std::fs::write(root.join("open/T-1-x.md"), "a").unwrap();
        std::fs::write(root.join("claimed/T-1-x.md"), "b").unwrap();
        let src = root.join("open").join("T-1-x.md");
        let dst = root.join("claimed").join("T-1-x.md");
        let error = move_item(root, &src, "claimed").unwrap_err();
        assert_eq!(error.type_name(), "FileExistsError");
        let quote = |path: &Path| pm_pycompat::pyfmt::py_repr_str(&display(path));
        #[cfg(unix)]
        assert_eq!(error.to_string(), format!("[Errno 17] File exists: {} -> {}", quote(&src), quote(&dst)));
        #[cfg(windows)]
        assert!(error.to_string().starts_with("[WinError 183] ") && error.to_string().ends_with(&format!(": {} -> {}", quote(&src), quote(&dst))));
        assert_eq!(std::fs::read_to_string(&src).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "b");
        // 같은 경로도 거절한다.
        assert_eq!(move_item(root, &src, "open").unwrap_err().type_name(), "FileExistsError");
        // 대상 폴더가 없으면 만든다.
        let moved = move_item(root, &src, "blocked").unwrap();
        assert_eq!(moved, root.join("blocked").join("T-1-x.md"));
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "a");
        assert!(!src.exists());
    }

    /// Windows 는 대상 확인을 따로 하지 않는다. 대상이 있으면 OS 호출(`rename_no_replace`)이 183 으로 거절하고, 원본이 없으면
    /// 대상이 있어도 원본 오류 `[WinError 2]` 다(Python Windows `os.rename` 과 같다. 먼저 확인하는 구현이면 183 이 된다).
    #[cfg(windows)]
    #[test]
    fn windows_move_checks_and_moves_in_one_os_call() {
        let d = TempDir::new();
        let root = d.path();
        std::fs::create_dir_all(root.join("open")).unwrap();
        std::fs::create_dir_all(root.join("claimed")).unwrap();
        let src = root.join("open").join("T-1-x.md");
        let dst = root.join("claimed").join("T-1-x.md");
        std::fs::write(&src, "a").unwrap();
        std::fs::write(&dst, "b").unwrap();
        let error = crate::fs::rename_no_replace(&src, &dst).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(183), "{error}");
        assert_eq!((std::fs::read_to_string(&src).unwrap(), std::fs::read_to_string(&dst).unwrap()), ("a".into(), "b".into()));
        let missing = root.join("open").join("T-9-x.md");
        let taken = root.join("claimed").join("T-9-x.md");
        std::fs::write(&taken, "c").unwrap();
        let error = move_item(root, &missing, "claimed").unwrap_err();
        let quote = |path: &Path| pm_pycompat::pyfmt::py_repr_str(&display(path));
        assert_eq!(error.type_name(), "FileNotFoundError", "{error}");
        assert!(error.to_string().starts_with("[WinError 2] ") && error.to_string().ends_with(&format!(": {} -> {}", quote(&missing), quote(&taken))), "{error}");
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "c");
        // 같은 경로는 Windows 에서도 거절한다(파일 그대로).
        let error = move_item(root, &src, "open").unwrap_err();
        assert!(error.type_name() == "FileExistsError" && error.to_string().starts_with("[WinError 183] "), "{error}");
        assert_eq!(std::fs::read_to_string(&src).unwrap(), "a");
    }

    #[test]
    fn move_ticket_with_a_korean_name() {
        let d = TempDir::new();
        let home = board_home(d.path());
        let src = seed(&home, "open", "T-0003-한글 제목.md", "---\nid: T-0003\n---\nb\r\n");
        let moved = move_ticket(&home, &src, "claimed").unwrap();
        assert_eq!(moved, tickets_dir(&home).join("claimed").join("T-0003-한글 제목.md"));
        assert_eq!(std::fs::read(&moved).unwrap(), b"---\nid: T-0003\n---\nb\r\n");
    }

    /// 대소문자만 다른 대상 — 대소문자를 가르지 않는 파일 시스템(Windows)은 같은 이름으로 보고 거절한다.
    #[test]
    fn move_to_a_case_variant_name_follows_the_file_system() {
        let d = TempDir::new();
        let root = d.path();
        std::fs::create_dir_all(root.join("open")).unwrap();
        std::fs::create_dir_all(root.join("claimed")).unwrap();
        std::fs::write(root.join("open/T-0002-A.md"), "a").unwrap();
        std::fs::write(root.join("claimed/t-0002-a.md"), "b").unwrap();
        let folds_case = root.join("claimed/T-0002-A.md").exists();
        let result = move_item(root, &root.join("open/T-0002-A.md"), "claimed");
        assert_eq!(result.is_err(), folds_case, "{result:?}");
        assert_eq!(std::fs::read_to_string(root.join("claimed/t-0002-a.md")).unwrap(), "b");
    }

    // ── 묶음 기록 ──

    #[test]
    fn cluster_member_list_rules() {
        assert_eq!(cluster_tickets(&map(&[("tickets", s(" T-1 "))])), ["T-1"]);
        assert_eq!(
            cluster_tickets(&map(&[("tickets", Value::Seq(vec![s("T-1"), s("  "), Value::Int(7), Value::Null, s("")]))])),
            ["T-1", "7", "None"]
        );
        assert!(cluster_tickets(&map(&[("tickets", Value::Int(3))])).is_empty());
        assert!(cluster_tickets(&map(&[])).is_empty());
        assert!(cluster_tickets(&s("x")).is_empty());
    }

    #[test]
    fn all_clusters_skips_damaged_and_unnamed_records() {
        let d = TempDir::new();
        let home = board_home(d.path());
        assert!(all_clusters(&home, &quiet()).unwrap().is_empty(), "폴더 없음");
        let dir = clusters_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("C-b.md"), "---\nid: C-b\ntickets: [T-1]\n---\n").unwrap();
        std::fs::write(dir.join("C-a.md"), "---\nid: C-a\n---\n").unwrap();
        std::fs::write(dir.join("C-c.md"), "---\nid: '  '\n---\n").unwrap();
        std::fs::write(dir.join("C-d.md"), "---\ntitle: \"broken: \n---\n").unwrap();
        std::fs::write(dir.join("C-e.md"), "---\nid: 0\n---\n").unwrap();
        std::fs::write(dir.join("x.md"), "---\nid: x\n---\n").unwrap();
        let (out, memory) = capture();
        let found = all_clusters(&home, &out).unwrap();
        out.finish().unwrap();
        let ids: Vec<String> = found.iter().map(|fm| py_str(fm.get("id").unwrap())).collect();
        assert_eq!(ids, ["C-a", "C-b"]);
        let warnings = String::from_utf8(memory.0.borrow().clone()).unwrap();
        assert!(warnings.starts_with("경고: 티켓을 읽지 못해 건너뜁니다 — "), "{warnings}");
        assert!(warnings.contains("C-d.md"));
    }

    /// `test_s4b_board_flow.py::test_cluster_record_does_not_cross_homes` — 묶음 기록은 쓴 홈에서만 읽힌다.
    #[test]
    fn cluster_record_does_not_cross_homes() {
        let d = TempDir::new();
        let a = home_at(&d.path().join("a"), None, None).unwrap();
        let b = home_at(&d.path().join("b"), None, None).unwrap();
        dump_cluster(&a, &map(&[("id", s("C-unit")), ("tickets", Value::Seq(vec![s("T-0042")])), ("status", s("open"))])).unwrap();
        let found = load_cluster(&a, "unit", &quiet()).unwrap().expect("a 의 기록");
        assert_eq!(found.get("tickets"), Some(&Value::Seq(vec![s("T-0042")])));
        assert_eq!(load_cluster(&b, "unit", &quiet()).unwrap(), None);
    }

    /// `test_s4b_board_flow.py::test_strict_cluster_read_does_not_turn_corruption_into_empty` — 엄격 읽기는 손상 기록을 빈 목록이 아니라
    /// 정지 사유로 돌려준다.
    #[test]
    fn strict_cluster_read_does_not_turn_corruption_into_empty() {
        let d = TempDir::new();
        let home = home_at(&d.path().join("a"), None, None).unwrap();
        let path = cluster_record_path(&home, "unit");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "---\nid: [unterminated\n---\n").unwrap();
        let reason = all_clusters_strict(&home, &quiet()).unwrap().expect_err("손상 기록은 정지 사유");
        assert!(reason.contains("전수 확인"), "{reason}");
    }

    #[cfg(unix)]
    #[test]
    fn cluster_folder_os_error_is_an_engine_error() {
        let d = TempDir::new();
        let home = board_home(d.path());
        std::os::unix::fs::symlink("clusters", clusters_dir(&home)).unwrap();
        assert_eq!(all_clusters(&home, &quiet()).unwrap_err().kind, "OSError");
    }

    /// 이름 순서 열쇠 — Python `PureWindowsPath`·`PurePosixPath` 정렬과 같다(T-1105 설계 실측 16).
    #[test]
    fn name_order_follows_each_os_rule() {
        let names = ["C-Beta.md", "C-alpha.md", "C-ab.md", "C-AB-x.md", "C-a.b.md", "C-a_b.md"];
        let sorted = |os: Os| {
            let mut names = names.to_vec();
            names.sort_by_key(|name| name_order(os, name));
            names
        };
        assert_eq!(sorted(Os::Windows), ["C-a.b.md", "C-a_b.md", "C-AB-x.md", "C-ab.md", "C-alpha.md", "C-Beta.md"]);
        assert_eq!(sorted(Os::Other), ["C-AB-x.md", "C-Beta.md", "C-a.b.md", "C-a_b.md", "C-ab.md", "C-alpha.md"]);
        // ASCII 밖 이름(순서만 본다, 폴더에는 쓰지 않는다): 기대값은 같은 입력 순서의 Python 3.12
        // `sorted(PureWindowsPath/PurePosixPath)` 실측이다. 한글은 대소문자가 없어 두 규칙에서 같은 자리다.
        let wide = ["C-한글.md", "C-ä.md", "C-Z.md", "C-가나.md", "C-Ä.md", "C-_.md"];
        let sorted_wide = |os: Os| {
            let mut names = wide.to_vec();
            names.sort_by_key(|name| name_order(os, name));
            names
        };
        assert_eq!(sorted_wide(Os::Windows), ["C-_.md", "C-Z.md", "C-ä.md", "C-Ä.md", "C-가나.md", "C-한글.md"]);
        assert_eq!(sorted_wide(Os::Other), ["C-Z.md", "C-_.md", "C-Ä.md", "C-ä.md", "C-가나.md", "C-한글.md"]);
        // 실제 폴더의 정렬도 이 OS 규칙을 따른다.
        let d = TempDir::new();
        for name in names {
            std::fs::write(d.path().join(name), "").unwrap();
        }
        let got: Vec<String> = sorted_glob(d.path(), "C-*.md")
            .unwrap()
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(got, sorted(Os::CURRENT));
    }
}
