//! 티켓 파일 조회·읽기·쓰기 (Python `infra/ticket_store.py` 일부).

use crate::fnmatch::glob_names;
use crate::fs::{read_text, read_text_keep_newlines, FsError};
use crate::out::Out;
use crate::paths::{drafts_dir, rel_to_repo, tickets_dir};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_pycompat::pyfmt::py_rstrip;
use pm_pycompat::pyyaml::{safe_dump, Value};
use pm_core::ticket_rules::{parse_ticket_text, ticket_id_from_filename, TicketParseError, STATUS_DIRS};
use std::path::{Path, PathBuf};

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

/// `load_ticket_soft` — 순회용. 읽기·문법 실패와 매핑이 아닌 머리말은 경고 한 줄 뒤 None.
pub fn load_ticket_soft(home: &Home, path: &Path, out: &Out) -> Option<(Value, String)> {
    match load_ticket(path) {
        Err(e) => {
            out.err_line(&format!(
                "경고: 티켓을 읽지 못해 건너뜁니다 — {} ({}: {e})\n  · frontmatter YAML 문법을 확인하세요 (콜론 포함 값은 인용 필요 — title: \"a: b\").",
                rel_to_repo(home, path),
                e.type_name()
            ));
            None
        }
        Ok((fm, _)) if !matches!(fm, Value::Map(_)) => {
            out.err_line(&format!(
                "경고: 티켓 frontmatter 가 매핑이 아니라 건너뜁니다 — {} ({})",
                rel_to_repo(home, path),
                fm.type_name()
            ));
            None
        }
        Ok(loaded) => Some(loaded),
    }
}

/// `_canonical_ticket_id` — 머리말 `id` 가 진실, 없거나 못 읽으면 파일명.
fn canonical_ticket_id(path: &Path) -> Option<String> {
    if let Ok((fm, _)) = load_ticket(path) {
        if let Some(Value::Str(id)) = fm.get("id") {
            if !id.is_empty() {
                return Some(id.clone());
            }
        }
    }
    ticket_id_from_filename(&path.file_name()?.to_string_lossy())
}

fn search_dirs(home: &Home) -> Vec<(String, PathBuf)> {
    let mut dirs: Vec<(String, PathBuf)> =
        STATUS_DIRS.iter().map(|s| (s.to_string(), tickets_dir(home).join(s))).collect();
    dirs.push(("draft".into(), drafts_dir(home)));
    dirs
}

/// 파이썬 `sorted(Path.glob(...))` — 경로 문자열 순서.
fn sorted_glob(dir: &Path, pattern: &str) -> Result<Vec<PathBuf>, EngineError> {
    let mut names = glob_names(dir, pattern)?;
    names.sort();
    Ok(names.into_iter().map(|n| dir.join(n)).collect())
}

/// `find_ticket_exact`.
pub fn find_ticket_exact(home: &Home, tid: &str) -> Result<Option<(String, PathBuf)>, EngineError> {
    for (status, dir) in search_dirs(home) {
        for path in sorted_glob(&dir, &format!("{tid}-*.md"))? {
            if canonical_ticket_id(&path).as_deref() == Some(tid) {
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

/// `find_ticket` — 정확 일치 우선, 없으면 첫 매칭 대체(경고), 그다음 draft.
pub fn find_ticket(home: &Home, tid: &str, out: &Out) -> Result<(String, PathBuf), FindTicketError> {
    if let Some(found) = find_ticket_exact(home, tid)? {
        return Ok(found);
    }
    let loud = |status: String, path: PathBuf| {
        if let Some(canonical) = canonical_ticket_id(&path) {
            if canonical != tid {
                out.err_line(&format!(
                    "⚠ 정확 일치 티켓 없음 — {} (canonical {canonical}) 로 대체",
                    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                ));
            }
        }
        (status, path)
    };
    let pattern = format!("{tid}-*.md");
    for status in STATUS_DIRS {
        let dir = tickets_dir(home).join(status);
        if let Some(first) = glob_names(&dir, &pattern)?.into_iter().next() {
            return Ok(loud(status.to_string(), dir.join(first)));
        }
    }
    if let Some(first) = glob_names(&drafts_dir(home), &pattern)?.into_iter().next() {
        return Ok(loud("draft".into(), drafts_dir(home).join(first)));
    }
    Err(FindTicketError::NotFound(format!("ticket not found: {tid}")))
}

/// `_dominant_newline`.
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

/// `ticket_newline` — 그 파일의 현재 지배 개행(없음·읽기 실패는 LF).
pub fn ticket_newline(path: &Path) -> &'static str {
    match read_text_keep_newlines(path) {
        Ok(text) => dominant_newline(&text, "\n"),
        Err(_) => "\n",
    }
}

/// `_ticket_document` — 머리말 직렬화 + 본문을 그 파일의 개행 표기로.
pub fn ticket_document(fm: &Value, body: &str, newline: &str) -> String {
    let dumped = safe_dump(fm);
    let doc = format!("---\n{}\n---\n{body}", py_rstrip(&dumped));
    if newline == "\n" { doc } else { doc.replace('\n', newline) }
}

/// `dump_ticket` — 번역 없이 UTF-8 로 쓴다.
pub fn dump_ticket(path: &Path, fm: &Value, body: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let doc = ticket_document(fm, body, ticket_newline(path));
    std::fs::write(path, doc.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::home_at;
    use crate::out::Out;
    use crate::tempdir::TempDir;

    fn seed(home: &Home, status: &str, name: &str, text: &str) -> PathBuf {
        let p = tickets_dir(home).join(status).join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn exact_lookup_prefers_frontmatter_id_over_prefix_glob() {
        let d = TempDir::new();
        let home = home_at(d.path(), None, None).unwrap();
        std::fs::create_dir_all(tickets_dir(&home)).unwrap();
        seed(&home, "open", "T-0036-001-x.md", "---\nid: T-0036-001\n---\n");
        let real = seed(&home, "done", "T-0036-y.md", "---\nid: T-0036\n---\n");
        assert_eq!(find_ticket_exact(&home, "T-0036").unwrap(), Some(("done".into(), real)));
        let memory = |terminal| crate::out::Sink { writer: Box::new(Vec::new()), terminal, encoding: crate::out::Encoding::Utf8 };
        let out = Out::new(memory(false), memory(false));
        assert!(matches!(find_ticket(&home, "T-9999", &out), Err(FindTicketError::NotFound(m)) if m == "ticket not found: T-9999"));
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
    }
}
