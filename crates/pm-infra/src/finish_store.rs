//! 완료 기록의 조회 (Python `infra/finish_store.py`): 정확 티켓 한 번 읽기, 제목·touches·`claimed_at`, done 수, 귀속 창 touches,
//! 묶음 기록의 통합 브랜치·멤버, 이 실행이 쓴 산출물.
//!
//! Python 판과 다르게 가는 곳: 정확 일치 티켓이 없으면 빈 머리말이 아니라 엔진 오류(D6), touches 의 글이 아닌 값은 버리지 않고
//! 엔진 오류(D1), 귀속 창의 done 티켓 읽기 OS 오류는 창 밖이 아니라 엔진 오류(D10), 이 실행이 쓴 산출물의 티켓 없음은 log 만이
//! 아니라 엔진 오류다.

use crate::board_git;
use crate::fs::is_dir;
use crate::out::Out;
use crate::paths::{display, tickets_dir};
use crate::stores::rounds_dir_for_ticket;
use crate::ticket_store::{cluster_record_path, find_ticket_exact, load_cluster, load_error, load_ticket, load_ticket_mapping, name_order, sorted_glob};
use crate::env::Env;
use pm_core::cluster_rules::ticket_cluster;
use pm_core::exit::EngineError;
use pm_core::finish_rules::clean_touches;
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::round_rules::parse_round_filename;
use pm_core::ticket_rules::STATUS_DIRS;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

const TICKET_GLOB: &str = "T-*.md";
const DONE_DIR: &str = "done";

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
            "OS 오류",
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

/// 티켓 머리말의 `touches`. 꼴이 틀리면 티켓 경로와 까닭의 엔진 오류다.
pub fn touches_of(path: &Path, frontmatter: &Value) -> Result<Vec<String>, EngineError> {
    clean_touches(frontmatter.get("touches"))
        .map_err(|error| EngineError::new(pm_core::finish_rules::TouchesValueError::TYPE_NAME, format!("{}: {error}", display(path))))
}

/// `count_board_done` — board 뿌리의 `tickets/done/T-*.md` 개수(폴더가 없으면 0).
pub fn count_board_done(home: &Home) -> Result<usize, EngineError> {
    Ok(sorted_glob(&tickets_dir(home).join(DONE_DIR), TICKET_GLOB)?.len())
}

/// `_round_stage_candidates(tickets_dir, ticket)` — 티켓 라운드 폴더에 있는 라운드 파일(이름 문법 `parse_round_filename`)만. 폴더가
/// 없으면 빈 목록, 이름이 UTF-8 이 아닌 항목은 라운드가 아니다. 안전하지 않은 티켓 ID 와 목록 읽기 실패는 엔진 오류다.
fn round_stage_candidates(tickets: &Path, ticket: &str) -> Result<Vec<PathBuf>, EngineError> {
    let directory = rounds_dir_for_ticket(ticket, tickets).map_err(|error| EngineError::new("값 오류", error.to_string()))?;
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
    paths.push(cluster_record_path(home, &ticket_cluster(ticket, Some(&snapshot.frontmatter))?));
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
    let cluster = ticket_cluster(ticket, Some(&frontmatter).filter(|fm| matches!(fm, Value::Map(_))))?;
    let record = load_cluster(home, &cluster, out)?;
    Ok((cluster, record))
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

    // ── 정확 일치·제목·touches (test_ticket_finish.py, test_review_convergence_check.py) ──

    /// `three_ticket_consumers_never_answer_with_a_prefixed_ticket`: `T-0001` 과 `T-0001-001` 이 함께 있어도 제목·touches 는
    /// 정확 일치 티켓의 값이다.
    #[test]
    fn three_ticket_consumers_never_answer_with_a_prefixed_ticket() {
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0001-001-other.md", &ticket("T-0001-001", "claimed", "touches: [other.py]\nclaimed_at: '2026-01-02T00:00:00Z'\n"));
        put(&home, "claimed", "T-0001-mine.md", &ticket("T-0001", "claimed", "touches: [mine.py]\nclaimed_at: '2026-01-01T00:00:00Z'\n"));
        let snapshot = ticket_snapshot(&home, "T-0001").unwrap();
        assert_eq!(ticket_title(&snapshot), "제목 T-0001");
        assert_eq!(ticket_touches(&snapshot).unwrap(), ["mine.py"]);
    }

    /// `missing_ticket_keeps_each_consumer_on_its_own_fail_soft` 바꿔 옮김(D6): 정확 일치 티켓이 없으면 빈 값이 아니라 엔진 오류다.
    #[test]
    fn missing_ticket_is_an_engine_error() {
        let (_dir, home) = inline_home();
        put(&home, "claimed", "T-0001-001-other.md", &ticket("T-0001-001", "claimed", "touches: [other.py]\n"));
        let error = ticket_snapshot(&home, "T-0001").unwrap_err();
        assert_eq!(error.kind, "OS 오류");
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
            assert_eq!(error.kind, "값 오류");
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
        assert_eq!(engine_written_paths(&home, &env, "T-0404", &dir.path().join("log.md")).unwrap_err().kind, "OS 오류");
    }

    // ── 묶음 기록 ──

}
