//! 완료 기록의 조회 (Python `infra/finish_store.py`): 정확 티켓 한 번 읽기, 제목·touches·`claimed_at`, done 수, 귀속 창 touches,
//! 묶음 기록의 통합 브랜치·멤버, 이 실행이 쓴 산출물.
//!
//! Python 판과 다르게 가는 곳: 정확 일치 티켓이 없으면 빈 머리말이 아니라 엔진 오류(D6), touches 의 글이 아닌 값은 버리지 않고
//! 엔진 오류(D1), 귀속 창의 done 티켓 읽기 OS 오류는 창 밖이 아니라 엔진 오류(D10), 이 실행이 쓴 산출물의 티켓 없음은 log 만이
//! 아니라 엔진 오류다.

use crate::board_git;
use crate::fs::{is_dir, read_text_lossy};
use crate::out::Out;
use crate::paths::{display, tickets_dir};
use crate::stores::rounds_dir_for_ticket;
use crate::ticket_store::{cluster_record_path, cluster_tickets, find_ticket_exact, load_cluster, load_error, load_ticket, load_ticket_mapping, name_order, sorted_glob};
use crate::env::Env;
use pm_core::cluster_rules::ticket_cluster;
use pm_core::exit::EngineError;
use pm_core::finish_rules::{clean_touches, fallback_frontmatter_scalar, frontmatter_head, parse_utc_iso};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::round_rules::parse_round_filename;
use pm_core::ticket_rules::STATUS_DIRS;
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

const TICKET_GLOB: &str = "T-*.md";
const DONE_DIR: &str = "done";
const CLAIMED_DIR: &str = "claimed";
const COMPLETED_AT_KEY: &str = "completed_at";

/// 정확 일치로 찾은 티켓 한 번 읽기(Python `_ticket_frontmatter_snapshot`). 한 실행 안에서 같은 티켓을 두 번 다르게 찾지 않는다.
#[derive(Debug, Clone)]
pub struct TicketSnapshot {
    pub status: String,
    pub path: PathBuf,
    pub frontmatter: Value,
    pub body: String,
}

/// `_ticket_frontmatter_snapshot(home, ticket)` — 정확 일치(`find_ticket_exact`) 하나를 읽는다. 없으면 엔진 오류(D6), 읽기·문법
/// 실패와 매핑이 아닌 머리말도 엔진 오류다.
pub fn ticket_snapshot(home: &Home, ticket: &str) -> Result<TicketSnapshot, EngineError> {
    let Some((status, path)) = find_ticket_exact(home, ticket)? else {
        return Err(EngineError::new(
            "FileNotFoundError",
            format!("{ticket} 명세 파일을 board 에서 정확히 찾지 못했다 — 완료 기록의 판정 입력이 없다"),
        ));
    };
    let (frontmatter, body) = load_ticket_mapping(home, &path)?;
    Ok(TicketSnapshot { status, path, frontmatter, body })
}

/// `get_ticket_title` — `title` 이 비지 않은 글이면 그 글, 아니면 빈 글.
pub fn ticket_title(snapshot: &TicketSnapshot) -> String {
    match snapshot.frontmatter.get("title") {
        Some(Value::Str(title)) if !title.is_empty() => title.clone(),
        _ => String::new(),
    }
}

/// `get_ticket_touches` — 다듬은 글 목록. 글이 아닌 값은 티켓 경로를 원인으로 단 엔진 오류(D1).
pub fn ticket_touches(snapshot: &TicketSnapshot) -> Result<Vec<String>, EngineError> {
    touches_of(&snapshot.path, &snapshot.frontmatter)
}

fn touches_of(path: &Path, frontmatter: &Value) -> Result<Vec<String>, EngineError> {
    clean_touches(frontmatter.get("touches"))
        .map_err(|error| EngineError::new(pm_core::finish_rules::TouchesValueError::TYPE_NAME, format!("{}: {error}", display(path))))
}

/// `get_ticket_claimed_at` — `claimed_at` 글을 다듬어 비지 않으면 그 글. 글이 아니면 None(창을 못 정해 `claimed/` 만 본다).
pub fn ticket_claimed_at(snapshot: &TicketSnapshot) -> Option<String> {
    match snapshot.frontmatter.get("claimed_at") {
        Some(Value::Str(text)) => Some(py_strip(text)).filter(|text| !text.is_empty()).map(str::to_string),
        _ => None,
    }
}

/// `count_board_done` — board 뿌리의 `tickets/done/T-*.md` 개수(폴더가 없으면 0).
pub fn count_board_done(home: &Home) -> Result<usize, EngineError> {
    Ok(sorted_glob(&tickets_dir(home).join(DONE_DIR), TICKET_GLOB)?.len())
}

/// `_done_paths_in_window(home, since)` — `done/` 가운데 머리의 `completed_at` 이 `since` 이후인 티켓. `since` 가 없거나 꼴이 틀리면
/// 빈 목록(창을 정하지 못한다), `completed_at` 이 없거나 꼴이 틀린 티켓은 창 밖이다. 읽기 OS 오류는 엔진 오류(D10)이고 UTF-8 이
/// 아닌 바이트는 대체 글자로 읽는다(머리 스칼라만 본다).
fn done_paths_in_window(home: &Home, since: Option<&str>) -> Result<Vec<PathBuf>, EngineError> {
    let Some(window_start) = since.and_then(parse_utc_iso) else { return Ok(Vec::new()) };
    let done_dir = tickets_dir(home).join(DONE_DIR);
    if !is_dir(&done_dir)? {
        return Ok(Vec::new());
    }
    let mut in_window = Vec::new();
    for path in sorted_glob(&done_dir, TICKET_GLOB)? {
        let text = read_text_lossy(&path)?;
        let completed_at = fallback_frontmatter_scalar(frontmatter_head(&text), COMPLETED_AT_KEY).and_then(|value| parse_utc_iso(&value));
        if completed_at.is_some_and(|stamp| stamp >= window_start) {
            in_window.push(path);
        }
    }
    Ok(in_window)
}

/// `get_in_window_ticket_touches(home, since=)` — 귀속 창(`claimed/` 전부와 `since` 뒤 완료된 `done/`)의 티켓별 touches, 처음 나온
/// 차례(같은 ID 는 뒤 값으로 바꾼다). `claimed/` 폴더 없음, 티켓 읽기·문법 실패, id·status 손상, 글이 아닌 touches 는 엔진 오류다.
pub fn in_window_ticket_touches(home: &Home, since: Option<&str>) -> Result<Vec<(String, Vec<String>)>, EngineError> {
    let claimed_dir = tickets_dir(home).join(CLAIMED_DIR);
    if !is_dir(&claimed_dir)? {
        return Err(EngineError::new("FileNotFoundError", format!("claimed 티켓 디렉터리 부재: {}", display(&claimed_dir))));
    }
    let mut window: Vec<(&str, PathBuf)> = sorted_glob(&claimed_dir, TICKET_GLOB)?.into_iter().map(|path| (CLAIMED_DIR, path)).collect();
    window.extend(done_paths_in_window(home, since)?.into_iter().map(|path| (DONE_DIR, path)));
    let mut found: Vec<(String, Vec<String>)> = Vec::new();
    for (status, path) in window {
        let (frontmatter, _body) = load_ticket(&path).map_err(load_error)?;
        let id = match frontmatter.get("id") {
            Some(Value::Str(id)) if !py_strip(id).is_empty() => py_strip(id).to_string(),
            _ => return Err(corrupt_window_ticket(&path, status)),
        };
        if frontmatter.get("status") != Some(&Value::Str(status.to_string())) {
            return Err(corrupt_window_ticket(&path, status));
        }
        let touches = touches_of(&path, &frontmatter)?;
        match found.iter_mut().find(|(known, _)| *known == id) {
            Some(entry) => entry.1 = touches,
            None => found.push((id, touches)),
        }
    }
    Ok(found)
}

fn corrupt_window_ticket(path: &Path, status: &str) -> EngineError {
    EngineError::new("ValueError", format!("{}: {status} frontmatter(id/status) 손상", display(path)))
}

/// `_round_stage_candidates(tickets_dir, ticket)` — 티켓 라운드 폴더에 있는 라운드 파일(이름 문법 `parse_round_filename`)만. 폴더가
/// 없으면 빈 목록, 이름이 UTF-8 이 아닌 항목은 라운드가 아니다. 안전하지 않은 티켓 ID 와 목록 읽기 실패는 엔진 오류다.
fn round_stage_candidates(tickets: &Path, ticket: &str) -> Result<Vec<PathBuf>, EngineError> {
    let directory = rounds_dir_for_ticket(ticket, tickets).map_err(|error| EngineError::new("ValueError", error.to_string()))?;
    if !is_dir(&directory)? {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(&directory).map_err(|error| crate::fs::FsError::io(error, &directory))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| crate::fs::FsError::io(error, &directory))?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if parse_round_filename(&name).is_some() && crate::fs::is_file(&entry.path())? {
            names.push(name);
        }
    }
    names.sort_by_key(|name| name_order(Os::CURRENT, name));
    Ok(names.into_iter().map(|name| directory.join(name)).collect())
}

/// `engine_written_paths(home, ticket, log_file)` — 이 실행이 쓴 산출물: log 파일, board 분리 구성이 아니면 티켓 파일의 지금 경로와
/// 상태 폴더마다의 같은 이름, 라운드 파일, 소속 묶음 기록과 크기 1 묶음 기록. 있음·추적 판정은 stage 계산이 한다. 티켓이 없으면
/// 엔진 오류다(선검사가 이미 같은 티켓을 읽었다).
pub fn engine_written_paths(home: &Home, env: &Env, ticket: &str, log_file: &Path) -> Result<Vec<PathBuf>, EngineError> {
    let mut paths = vec![log_file.to_path_buf()];
    if board_git::enabled(home, env)? {
        return Ok(paths);
    }
    let snapshot = ticket_snapshot(home, ticket)?;
    let tickets = tickets_dir(home);
    let name = snapshot.path.file_name().map(PathBuf::from).unwrap_or_default();
    paths.push(snapshot.path.clone());
    paths.extend(STATUS_DIRS.iter().map(|status| tickets.join(status).join(&name)));
    paths.extend(round_stage_candidates(&tickets, ticket)?);
    paths.push(cluster_record_path(home, &ticket_cluster(ticket, Some(&snapshot.frontmatter))));
    paths.push(cluster_record_path(home, ticket));
    Ok(paths)
}

/// `ticket_cluster_record(home, ticket)` — 묶음 ID 와 그 기록 머리말(없거나 손상이면 None, 손상은 경고 한 줄). 정확 일치 티켓이
/// 없으면 빈 머리말로 묶음 ID 를 정한다(크기 1 묶음).
pub fn ticket_cluster_record(home: &Home, ticket: &str, out: &Out) -> Result<(String, Option<Value>), EngineError> {
    let frontmatter = match find_ticket_exact(home, ticket)? {
        Some((_, path)) => {
            let (frontmatter, _body) = load_ticket(&path).map_err(load_error)?;
            frontmatter
        }
        None => Value::Map(Vec::new()),
    };
    let cluster = ticket_cluster(ticket, Some(&frontmatter).filter(|fm| matches!(fm, Value::Map(_))));
    let record = load_cluster(home, &cluster, out)?;
    Ok((cluster, record))
}

/// `_cluster_integration_branch(home, ticket)` — 묶음 기록의 `base_branch`. 기록이 없거나 `branch` 가 비었거나(제품에 연결되지 않은
/// 기록) `base_branch` 가 비지 않은 글이 아니면 None 이다(부르는 쪽이 멈춘다).
pub fn cluster_integration_branch(home: &Home, ticket: &str, out: &Out) -> Result<Option<String>, EngineError> {
    let (_cluster, record) = ticket_cluster_record(home, ticket, out)?;
    let Some(record) = record else { return Ok(None) };
    let branch = match record.get("branch") {
        Some(value) if value.truthy() => py_str(value),
        _ => String::new(),
    };
    if py_strip(&branch).is_empty() {
        return Ok(None);
    }
    match record.get("base_branch") {
        Some(Value::Str(declared)) => Ok(Some(py_strip(declared)).filter(|text| !text.is_empty()).map(str::to_string)),
        _ => Ok(None),
    }
}

/// `_cluster_member_ids(home, ticket)` — 묶음 기록의 멤버 ID(기록이 없으면 빈 목록).
pub fn cluster_member_ids(home: &Home, ticket: &str, out: &Out) -> Result<Vec<String>, EngineError> {
    let (_cluster, record) = ticket_cluster_record(home, ticket, out)?;
    Ok(record.map(|record| cluster_tickets(&record)).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;
    use crate::paths::home_at;

    /// 인라인 홈(`wiki/tickets/<상태>`)을 만든다.
    fn inline_home() -> (TempDir, Home) {
        let dir = TempDir::new();
        for status in STATUS_DIRS {
            std::fs::create_dir_all(dir.path().join(".project_manager").join("wiki").join("tickets").join(status)).unwrap();
        }
        let home = home_at(dir.path(), None, None).unwrap();
        (dir, home)
    }

    fn put(home: &Home, status: &str, name: &str, text: &str) -> PathBuf {
        let path = tickets_dir(home).join(status).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn ticket(id: &str, status: &str, extra: &str) -> String {
        format!("---\nid: {id}\ntitle: 제목 {id}\nstatus: {status}\n{extra}---\n# {id}\n")
    }

    fn null_out() -> Out {
        let sink = || crate::out::Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: crate::out::Encoding::Utf8 };
        Out::new(sink(), sink())
    }

    fn ids(found: &[(String, Vec<String>)]) -> Vec<&str> {
        found.iter().map(|(id, _)| id.as_str()).collect()
    }

    // ── 정확 일치·제목·touches (test_ticket_finish.py, test_review_convergence_check.py) ──

    /// `three_ticket_consumers_never_answer_with_a_prefixed_ticket`: `T-0001` 과 `T-0001-001` 이 함께 있어도 제목·touches·claimed_at 은
    /// 정확 일치 티켓의 값이다.
    #[test]
    fn three_ticket_consumers_never_answer_with_a_prefixed_ticket() {
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0001-001-other.md", &ticket("T-0001-001", "claimed", "touches: [other.py]\nclaimed_at: '2026-01-02T00:00:00Z'\n"));
        put(&home, "claimed", "T-0001-mine.md", &ticket("T-0001", "claimed", "touches: [mine.py]\nclaimed_at: '2026-01-01T00:00:00Z'\n"));
        let snapshot = ticket_snapshot(&home, "T-0001").unwrap();
        assert_eq!(ticket_title(&snapshot), "제목 T-0001");
        assert_eq!(ticket_touches(&snapshot).unwrap(), ["mine.py"]);
        assert_eq!(ticket_claimed_at(&snapshot).as_deref(), Some("2026-01-01T00:00:00Z"));
    }

    /// `missing_ticket_keeps_each_consumer_on_its_own_fail_soft` 바꿔 옮김(D6): 정확 일치 티켓이 없으면 빈 값이 아니라 엔진 오류다.
    #[test]
    fn missing_ticket_is_an_engine_error() {
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0001-001-other.md", &ticket("T-0001-001", "claimed", "touches: [other.py]\n"));
        let error = ticket_snapshot(&home, "T-0001").unwrap_err();
        assert_eq!(error.kind, "FileNotFoundError");
        assert!(error.detail.starts_with("T-0001 명세 파일을 board 에서 정확히 찾지 못했다"), "{}", error.detail);
    }

    /// `get_ticket_touches_non_list_returns_empty`·`get_ticket_touches_strips_list_whitespace_and_drops_empty` 바꿔 옮김(D1): 글
    /// 목록은 다듬고 빈 글을 빼며, 정수 값이나 목록 안 정수·null 은 티켓 경로를 단 엔진 오류다.
    #[test]
    fn ticket_touches_reject_non_text_with_ticket_path() {
        let (_dir, home) = inline_home();
        let path = put(&home, "claimed", "T-0002-t.md", &ticket("T-0002", "claimed", "touches: [' a.py ', '', b/]\n"));
        assert_eq!(ticket_touches(&ticket_snapshot(&home, "T-0002").unwrap()).unwrap(), ["a.py", "b/"]);
        for (touches, detail) in [
            ("touches: 7\n", "touches 값이 글이나 글 목록이 아니다: int"),
            ("touches: [x.py, 3, null]\n", "touches 목록에 글이 아닌 값이 있다: int"),
        ] {
            std::fs::write(&path, ticket("T-0002", "claimed", touches)).unwrap();
            let error = ticket_touches(&ticket_snapshot(&home, "T-0002").unwrap()).unwrap_err();
            assert_eq!(error.kind, "ValueError");
            assert_eq!(error.detail, format!("{}: {detail}", display(&path)));
        }
        std::fs::write(&path, ticket("T-0002", "claimed", "touches: one.py\n")).unwrap();
        assert_eq!(ticket_touches(&ticket_snapshot(&home, "T-0002").unwrap()).unwrap(), ["one.py"]);
        std::fs::write(&path, ticket("T-0002", "claimed", "title2: x\n").replace("title: 제목 T-0002\n", "title: 5\n")).unwrap();
        assert_eq!(ticket_title(&ticket_snapshot(&home, "T-0002").unwrap()), "");
    }

    // ── done 수 (test_board_root_external_tools.py) ──

    /// `ticket_finish_count_board_done_calls_tickets_dir_not_constant`: board 분리 구성이면 PM 홈 상수 자리가 아니라 board 뿌리의
    /// done 을 센다.
    #[test]
    fn ticket_finish_count_board_done_calls_tickets_dir_not_constant() {
        let dir = TempDir::new();
        let board = dir.path().join(".project_manager").join("board");
        std::fs::create_dir_all(board.join("tickets").join("done")).unwrap();
        std::fs::create_dir_all(board.join(".git")).unwrap();
        let wiki_done = dir.path().join(".project_manager").join("wiki").join("tickets").join("done");
        std::fs::create_dir_all(&wiki_done).unwrap();
        std::fs::write(wiki_done.join("T-0001-a.md"), "x").unwrap();
        std::fs::write(board.join("tickets").join("done").join("T-0002-b.md"), "x").unwrap();
        std::fs::write(board.join("tickets").join("done").join("T-0003-c.md"), "x").unwrap();
        std::fs::write(board.join("tickets").join("done").join("note.md"), "x").unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        assert_eq!(home.board_root, board);
        assert_eq!(count_board_done(&home).unwrap(), 2);
    }

    // ── 귀속 창 (test_ticket_finish_cluster_attribution.py) ──

    fn done(home: &Home, id: &str, completed_at: &str) -> PathBuf {
        put(home, "done", &format!("{id}-t.md"), &ticket(id, "done", &format!("completed_at: '{completed_at}'\ntouches: [{id}.py]\n")))
    }

    #[test]
    fn window_includes_done_tickets_completed_after_my_claim() {
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0009-t.md", &ticket("T-0009", "claimed", "touches: [mine.py]\n"));
        done(&home, "T-0001", "2026-08-02T00:00:00Z");
        let found = in_window_ticket_touches(&home, Some("2026-08-01T00:00:00+00:00")).unwrap();
        assert_eq!(found, [("T-0009".to_string(), vec!["mine.py".to_string()]), ("T-0001".to_string(), vec!["T-0001.py".to_string()])]);
    }

    #[test]
    fn window_excludes_done_tickets_completed_before_my_claim() {
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0009-t.md", &ticket("T-0009", "claimed", ""));
        done(&home, "T-0001", "2026-07-30T00:00:00Z");
        put(&home, "done", "T-0002-t.md", &ticket("T-0002", "done", "touches: [b.py]\n"));
        done(&home, "T-0003", "not-a-time");
        assert_eq!(ids(&in_window_ticket_touches(&home, Some("2026-08-01T00:00:00Z")).unwrap()), ["T-0009"]);
    }

    #[test]
    fn missing_claimed_at_folds_to_the_claimed_only_window() {
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0009-t.md", &ticket("T-0009", "claimed", ""));
        done(&home, "T-0001", "2099-01-01T00:00:00Z");
        let snapshot = ticket_snapshot(&home, "T-0009").unwrap();
        assert_eq!(ticket_claimed_at(&snapshot), None);
        assert_eq!(ids(&in_window_ticket_touches(&home, ticket_claimed_at(&snapshot).as_deref()).unwrap()), ["T-0009"]);
        assert_eq!(ids(&in_window_ticket_touches(&home, Some("2026-13-01T00:00:00Z")).unwrap()), ["T-0009"]);
    }

    /// 창 안 손상 티켓(머리 스칼라는 읽히지만 전체 YAML 이 깨짐)은 엔진 오류이고, id·status 가 어긋나도 엔진 오류다.
    #[test]
    fn in_window_broken_ticket_is_reported_as_a_snapshot_error() {
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0009-t.md", &ticket("T-0009", "claimed", ""));
        let broken = put(&home, "done", "T-0001-t.md", "---\nid: T-0001\nstatus: done\ncompleted_at: '2026-08-02T00:00:00Z'\ntouches: [a\n---\n");
        assert!(in_window_ticket_touches(&home, Some("2026-08-01T00:00:00Z")).is_err());
        std::fs::write(&broken, ticket("T-0001", "claimed", "completed_at: '2026-08-02T00:00:00Z'\n")).unwrap();
        let error = in_window_ticket_touches(&home, Some("2026-08-01T00:00:00Z")).unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail), ("ValueError", format!("{}: done frontmatter(id/status) 손상", display(&broken))));
        std::fs::remove_dir_all(tickets_dir(&home).join("claimed")).unwrap();
        let error = in_window_ticket_touches(&home, None).unwrap_err();
        assert_eq!(error.kind, "FileNotFoundError");
    }

    /// 창 밖 손상 티켓은 머리 스칼라만 읽고 전체를 파싱하지 않는다(UTF-8 아닌 바이트도 대체 글자로 읽는다).
    #[test]
    fn out_of_window_broken_ticket_is_never_fully_parsed() {
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0009-t.md", &ticket("T-0009", "claimed", ""));
        put(&home, "done", "T-0001-t.md", "---\nid: T-0001\ncompleted_at: '2026-07-01T00:00:00Z'\ntouches: [a\n---\n");
        let bytes = tickets_dir(&home).join("done").join("T-0002-t.md");
        std::fs::write(&bytes, b"---\nid: T-0002\ncompleted_at: '2026-07-01T00:00:00Z'\n\xff\xfe: [\n---\n").unwrap();
        assert_eq!(ids(&in_window_ticket_touches(&home, Some("2026-08-01T00:00:00Z")).unwrap()), ["T-0009"]);
    }

    /// D10: 창을 정할 수 있을 때 done 티켓 읽기의 OS 오류는 창 밖이 아니라 엔진 오류다.
    #[cfg(unix)]
    #[test]
    fn unreadable_done_ticket_is_an_engine_error() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0009-t.md", &ticket("T-0009", "claimed", ""));
        let path = done(&home, "T-0001", "2026-08-02T00:00:00Z");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            return; // 권한을 무시하는 실행자(root)에서는 재현되지 않는다.
        }
        let error = in_window_ticket_touches(&home, Some("2026-08-01T00:00:00Z")).unwrap_err();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(error.kind, "PermissionError");
    }

    // ── 이 실행이 쓴 산출물 (test_ticket_finish.py, test_git_scope_mutation.py) ──

    #[test]
    fn engine_written_paths_includes_existing_round_files() {
        let (dir, home) = inline_home();
        let env = Env::from_pairs(Vec::<(String, std::ffi::OsString)>::new());
        let path = put(&home, "claimed", "T-0005-t.md", &ticket("T-0005", "claimed", "cluster: C-gen\n"));
        let rounds = tickets_dir(&home).join("rounds").join("T-0005");
        std::fs::create_dir_all(&rounds).unwrap();
        std::fs::write(rounds.join("02-developer.md"), "x").unwrap();
        std::fs::write(rounds.join("01-architect.md"), "x").unwrap();
        let log = dir.path().join("log.md");
        let paths = engine_written_paths(&home, &env, "T-0005", &log).unwrap();
        let tickets = tickets_dir(&home);
        let mut want = vec![log.clone(), path.clone()];
        want.extend(STATUS_DIRS.iter().map(|status| tickets.join(status).join("T-0005-t.md")));
        want.push(rounds.join("01-architect.md"));
        want.push(rounds.join("02-developer.md"));
        want.push(tickets.join("clusters").join("C-gen.md"));
        want.push(tickets.join("clusters").join("C-T-0005.md"));
        assert_eq!(paths, want);
    }

    /// `engine_written_paths_excludes_non_round_and_temporary_files_by_grammar`: 라운드 이름 문법을 벗어난 `.md`, 점 접두 임시 파일,
    /// 폴더는 후보가 아니다.
    #[test]
    fn engine_written_paths_excludes_non_round_and_temporary_files_by_grammar() {
        let (dir, home) = inline_home();
        let env = Env::from_pairs(Vec::<(String, std::ffi::OsString)>::new());
        put(&home, "claimed", "T-0005-t.md", &ticket("T-0005", "claimed", ""));
        let rounds = tickets_dir(&home).join("rounds").join("T-0005");
        std::fs::create_dir_all(rounds.join("03-code-reviewer.md")).unwrap();
        for name in ["01-architect.md", "02-developer.md", "notes.md", "01-dev.md", ".01-architect.md.tmp", "1-architect.md", "02-developer.txt", "README"] {
            std::fs::write(rounds.join(name), "x").unwrap();
        }
        let paths = engine_written_paths(&home, &env, "T-0005", &dir.path().join("log.md")).unwrap();
        let round_paths: Vec<&PathBuf> = paths.iter().filter(|path| path.starts_with(&rounds)).collect();
        assert_eq!(round_paths, [&rounds.join("01-architect.md"), &rounds.join("02-developer.md")]);
    }

    /// `engine_written_paths_excludes_rounds_when_board_git_separated`·`engine_written_paths_are_this_runs_outputs_only`: board git
    /// 분리 구성이면 log 만이다(티켓·라운드·묶음 기록은 board git 이 커밋한다).
    #[test]
    fn engine_written_paths_excludes_rounds_when_board_git_separated() {
        let dir = TempDir::new();
        let board = dir.path().join(".project_manager").join("board");
        std::fs::create_dir_all(board.join("tickets").join("claimed")).unwrap();
        std::fs::create_dir_all(board.join(".git")).unwrap();
        std::fs::write(board.join("tickets").join("claimed").join("T-0005-t.md"), ticket("T-0005", "claimed", "")).unwrap();
        std::fs::create_dir_all(board.join("tickets").join("rounds").join("T-0005")).unwrap();
        std::fs::write(board.join("tickets").join("rounds").join("T-0005").join("01-architect.md"), "x").unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let env = Env::from_pairs(vec![("PATH".to_string(), path_var)]);
        let log = dir.path().join("log.md");
        assert_eq!(engine_written_paths(&home, &env, "T-0005", &log).unwrap(), [log]);
    }

    /// 티켓이 없으면 log 만이 아니라 엔진 오류다(선검사가 이미 읽은 티켓이다).
    #[test]
    fn engine_written_paths_missing_ticket_is_an_engine_error() {
        let (dir, home) = inline_home();
        let env = Env::from_pairs(Vec::<(String, std::ffi::OsString)>::new());
        assert_eq!(engine_written_paths(&home, &env, "T-0404", &dir.path().join("log.md")).unwrap_err().kind, "FileNotFoundError");
    }

    // ── 묶음 기록 ──

    /// 통합 브랜치: `branch` 가 비면(제품에 연결되지 않은 기록) None, `base_branch` 가 글이 아니거나 비면 None. 멤버는 기록의 목록.
    #[test]
    fn cluster_integration_branch_reads_the_declared_record() {
        let (_dir, home) = inline_home();
        let out = null_out();
        put(&home, "claimed", "T-0002-t.md", &ticket("T-0002", "claimed", "cluster: C-gen\n"));
        assert_eq!(cluster_integration_branch(&home, "T-0002", &out).unwrap(), None);
        assert!(cluster_member_ids(&home, "T-0002", &out).unwrap().is_empty());
        let record = tickets_dir(&home).join("clusters").join("C-gen.md");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        for (fields, want) in [
            ("branch: task/gen\nbase_branch: ' t1 '\n", Some("t1")),
            ("branch: ''\nbase_branch: t1\n", None),
            ("branch: task/gen\nbase_branch: 5\n", None),
            ("branch: task/gen\nbase_branch: '  '\n", None),
            ("branch: task/gen\n", None),
        ] {
            std::fs::write(&record, format!("---\nid: C-gen\ntickets: [T-0002, ' T-0004 ', '']\n{fields}---\n")).unwrap();
            assert_eq!(cluster_integration_branch(&home, "T-0002", &out).unwrap().as_deref(), want, "{fields}");
        }
        assert_eq!(cluster_member_ids(&home, "T-0002", &out).unwrap(), ["T-0002", "T-0004"]);
        let (cluster, record) = ticket_cluster_record(&home, "T-0404", &out).unwrap();
        assert_eq!((cluster.as_str(), record.is_none()), ("C-T-0404", true));
    }
}
