//! 티켓 한 번 읽기 — 제목, touches, 묶음 기록. 정확 일치 티켓이 없거나 꼴이 틀리면 엔진 오류다.

use crate::out::Out;
use crate::paths::display;
use crate::ticket_store::{find_ticket_exact, load_cluster, load_error, load_ticket, load_ticket_mapping};
use pm_core::cluster_rules::ticket_cluster;
use pm_core::exit::EngineError;
use pm_core::finish_rules::clean_touches;
use pm_core::home::Home;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};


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

/// 티켓 머리말의 `touches`. 꼴이 틀리면 티켓 경로와 까닭의 엔진 오류다.
pub fn touches_of(path: &Path, frontmatter: &Value) -> Result<Vec<String>, EngineError> {
    clean_touches(frontmatter.get("touches"))
        .map_err(|error| EngineError::new(pm_core::finish_rules::TouchesValueError::TYPE_NAME, format!("{}: {error}", display(path))))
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
    use crate::paths::{home_at, tickets_dir};
    use pm_core::ticket_rules::STATUS_DIRS;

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

    fn read_touches(home: &Home) -> Result<Vec<String>, EngineError> {
        let snapshot = ticket_snapshot(home, "T-0002").unwrap();
        touches_of(&snapshot.path, &snapshot.frontmatter)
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
        assert_eq!(touches_of(&snapshot.path, &snapshot.frontmatter).unwrap(), ["mine.py"]);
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
        assert_eq!(read_touches(&home).unwrap(), ["a.py", "b/"]);
        for (touches, detail) in [
            ("touches: 7\n", "touches 값이 글이나 글 목록이 아니다: int"),
            ("touches: [x.py, 3, null]\n", "touches 목록에 글이 아닌 값이 있다: int"),
        ] {
            std::fs::write(&path, ticket("T-0002", "claimed", touches)).unwrap();
            let error = read_touches(&home).unwrap_err();
            assert_eq!(error.kind, "값 오류");
            assert_eq!(error.detail, format!("{}: {detail}", display(&path)));
        }
        std::fs::write(&path, ticket("T-0002", "claimed", "touches: one.py\n")).unwrap();
        assert_eq!(read_touches(&home).unwrap(), ["one.py"]);
        std::fs::write(&path, ticket("T-0002", "claimed", "title2: x\n").replace("title: 제목 T-0002\n", "title: 5\n")).unwrap();
        assert_eq!(ticket_title(&ticket_snapshot(&home, "T-0002").unwrap()), "");
    }

    // ── done 수 (test_board_root_external_tools.py) ──

    // ── 귀속 창 (test_ticket_finish_cluster_attribution.py) ──

    // ── 이 실행이 쓴 산출물 (test_ticket_finish.py, test_git_scope_mutation.py) ──

    // ── 묶음 기록 ──
}
