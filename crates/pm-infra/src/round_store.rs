//! 라운드 순번 (Python `infra/round_store.py` 의 순번 정하기). 파일은 부르는 쪽이 board 기록과 함께 쓴다. 폴더 훑기는
//! `stores::scan_round_files` 와 같은 함수다.

use crate::stores::{rounds_dir_for_ticket, scan_round_files, RoundsLoadError};
use pm_core::exit::EngineError;
use pm_core::round_rules::{require_role, round_filename, RoundsError};
use std::path::{Path, PathBuf};

/// 훑은 라운드 파일 (순번, 역할, 이름, 경로).
type ScannedRound = (u64, String, String, PathBuf);

/// 훑기 실패를 (규약 위반 값, 엔진 오류) 로 가른다.
fn scanned(directory: &Path) -> Result<Result<Vec<ScannedRound>, RoundsError>, EngineError> {
    match scan_round_files(directory) {
        Ok(found) => Ok(Ok(found)),
        Err(RoundsLoadError::Rounds(error)) => Ok(Err(error)),
        Err(RoundsLoadError::Engine(error)) => Err(error),
    }
}

/// 역할과 티켓 ID 를 확인하고 그 티켓의 라운드 폴더를 낸다.
fn checked_directory(tickets_dir: &Path, ticket_id: &str, role: &str) -> Result<PathBuf, RoundsError> {
    require_role(role)?;
    rounds_dir_for_ticket(ticket_id, tickets_dir)
}

/// 다음 순번의 라운드 파일 자리(파일은 만들지 않는다). 기록을 올리는 plan 안에서 부른다.
pub fn next_round_path(tickets_dir: &Path, ticket_id: &str, role: &str) -> Result<Result<PathBuf, RoundsError>, EngineError> {
    match checked_directory(tickets_dir, ticket_id, role) {
        Ok(directory) => next_in(&directory, role),
        Err(error) => Ok(Err(error)),
    }
}

fn next_in(directory: &Path, role: &str) -> Result<Result<PathBuf, RoundsError>, EngineError> {
    let existing = match scanned(directory)? {
        Ok(existing) => existing,
        Err(error) => return Ok(Err(error)),
    };
    let ordinal = existing.iter().map(|item| item.0).max().map_or(1, |highest| highest.saturating_add(1));
    Ok(round_filename(ordinal, role).map(|name| directory.join(name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::{load_rounds, verify_rounds};
    use crate::tempdir::TempDir;
    use pm_core::round_rules::{latest_round_of_role, previous_round_of_role, PROBLEM_GAP};

    const TICKET_TEXT: &str = "---\nid: T-XXXX\n---\n# T-XXXX — 라운드 공용 함수 테스트\n";
    const SEED_DATE: &str = "2026-01-02";

    struct Board {
        _dir: TempDir,
        tickets: PathBuf,
    }

    fn board() -> Board {
        let dir = TempDir::new();
        let tickets = dir.path().join("board").join("tickets");
        Board { _dir: dir, tickets }
    }

    fn seed(role: &str) -> String {
        pm_core::round_form::render_round_form(role, TICKET_TEXT, SEED_DATE, None, &[]).ok().unwrap().text
    }

    fn next(board: &Board, role: &str) -> Result<PathBuf, RoundsError> {
        next_round_path(&board.tickets, "T-0001", role).unwrap()
    }

    /// 다음 순번의 자리에 `content`(없으면 빈 양식)를 둔다.
    fn place(board: &Board, role: &str, content: Option<&str>) -> String {
        let path = next(board, role).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content.map_or_else(|| seed(role), str::to_string)).unwrap();
        path.file_name().unwrap().to_string_lossy().into_owned()
    }

    fn folder(board: &Board) -> PathBuf {
        board.tickets.join("rounds").join("T-0001")
    }

    fn loaded(board: &Board) -> Vec<pm_core::round_rules::Round> {
        load_rounds(&board.tickets, "T-0001").map_err(|_| "읽기 실패").unwrap()
    }

    fn problem_codes(board: &Board) -> Vec<String> {
        verify_rounds(&board.tickets, "T-0001").map_err(|_| "판정 실패").unwrap().into_iter().map(|problem| problem.code.to_string()).collect()
    }

    fn reviewer_output(finding: &str) -> String {
        let block = format!(r#"{{"version": 2, "findings": [{{"id": "{finding}", "class": "implementation-defect", "severity": "must-fix", "authority": "설계 §경계", "evidence": "probe rc=1", "recommendation": "{finding} 수정", "design_change": false}}], "confirmations": []}}"#);
        format!("## 리뷰 (code-reviewer · 2026-01-03)\n\n## must-fix\n- {finding}\n\n## 판정\n판정: 반려 · finding 1건(must-fix 1건)\n\n```pm-review-v1\n{block}\n```\n")
    }

    /// 첫 라운드는 01 이고 순번은 역할을 가리지 않고 티켓 안에서 잇는다. 자리만 정하고 파일은 만들지 않는다.
    #[test]
    fn rounds_are_numbered_across_roles_from_one() {
        let b = board();
        assert_eq!(next(&b, "architect").unwrap(), folder(&b).join("01-architect.md"));
        assert!(!b.tickets.exists());
        let placed = ["architect", "developer", "code-reviewer"].map(|role| place(&b, role, None));
        assert_eq!(placed, ["01-architect.md", "02-developer.md", "03-code-reviewer.md"]);
    }

    #[test]
    fn numbering_refuses_an_unparsable_neighbour() {
        let b = board();
        std::fs::create_dir_all(folder(&b)).unwrap();
        std::fs::write(folder(&b).join("notes.md"), "손으로 둔 파일\n").unwrap();
        let error = next(&b, "developer").unwrap_err();
        assert!(error.0.contains("문법"), "{}", error.0);
    }

    /// 측정 `round.reserve.badrole`·`unsafe_id`.
    #[test]
    fn numbering_refuses_roles_outside_the_round_role_set() {
        let b = board();
        assert_eq!(
            next(&b, "pm").unwrap_err().0,
            "라운드 역할이 아니다: 'pm' (허용: architect, developer, code-reviewer, researcher, additional-reviewer, qa)"
        );
        let unsafe_id = next_round_path(&b.tickets, "../x", "developer").unwrap().unwrap_err();
        assert_eq!(unsafe_id.0, "라운드 디렉터리 이름으로 쓸 수 없는 티켓 ID: '../x'");
        assert!(!b.tickets.exists());
    }

    /// 지운 라운드를 거부 표시와 함께 되살리면 순번의 빈틈이 닫히고, 그 라운드는 역할의 마지막 산출로 세지 않는다.
    #[test]
    fn a_restored_marked_round_closes_the_gap() {
        let b = board();
        for role in ["architect", "developer", "code-reviewer"] {
            place(&b, role, Some(&format!("## 산출 ({role} · 2026-01-03)\n\n내용\n")));
        }
        let target = folder(&b).join("02-developer.md");
        std::fs::remove_file(&target).unwrap();
        assert_eq!(problem_codes(&b), [PROBLEM_GAP]);
        std::fs::write(&target, seed("developer") + "<!-- pm-review-refused role=developer -->\n").unwrap();
        assert_eq!(problem_codes(&b), Vec::<String>::new());
        let rounds = loaded(&b);
        assert_eq!(rounds.iter().map(|r| r.ordinal).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(!rounds[1].pending);
        assert!(latest_round_of_role(&rounds, "developer").is_none());
    }

    /// 측정 `round.reserve.with_tmp`: 점 접두 파일(임시 파일·`.DS_Store`)은 순번으로 세지 않는다.
    #[test]
    fn stray_dot_prefixed_files_are_not_rounds_and_do_not_break_anything() {
        let b = board();
        place(&b, "developer", Some("## 구현 보충 (developer · 2026-01-03)\n\n산출\n"));
        std::fs::write(folder(&b).join(".DS_Store"), b"\x00").unwrap();
        std::fs::write(folder(&b).join(".05-architect.md.1.abc.tmp"), "t").unwrap();
        assert_eq!(loaded(&b).iter().map(|r| r.role.clone()).collect::<Vec<_>>(), ["developer"]);
        assert_eq!(problem_codes(&b), Vec::<String>::new());
        assert_eq!(place(&b, "developer", Some("x")), "02-developer.md");
    }

    #[test]
    fn latest_round_of_role_skips_rounds_without_output() {
        let b = board();
        let first = reviewer_output("F-001");
        place(&b, "code-reviewer", Some(&first));
        place(&b, "code-reviewer", None);
        let rounds = loaded(&b);
        let latest = latest_round_of_role(&rounds, "code-reviewer").unwrap();
        assert_eq!((latest.ordinal, latest.pending), (1, false));
        assert_eq!(previous_round_of_role(&rounds, "code-reviewer"), Some((1, first.as_str())));
    }

    /// 다른 역할의 라운드는 세지 않는다. 글은 바이트 그대로(CRLF) 읽는다.
    #[test]
    fn previous_round_of_role_ignores_other_roles_and_empty_input() {
        let b = board();
        let written = "## 구현 보충 (developer · 2026-01-03)\r\n\r\n산출\r\n";
        place(&b, "developer", Some(written));
        let rounds = loaded(&b);
        assert_eq!(rounds[0].text, written);
        assert_eq!(previous_round_of_role(&rounds, "code-reviewer"), None);
        assert!(latest_round_of_role(&[], "developer").is_none());
        assert_eq!(previous_round_of_role(&rounds, "developer").map(|found| found.0), Some(1));
    }
}
