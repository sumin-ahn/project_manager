//! board 분리 홈의 갱신(R6-06 수정 F-002, Python `test_plan_writes_template_to_board_when_separated`·`test_plan_template_already_at_board_no_change`·
//! `test_dry_run_board_separated_does_not_revive_wiki_template`·`test_apply_board_separated_writes_template_into_board` 옮김): `.project_manager/board/tickets`
//! 폴더가 있는 홈에서 티켓 틀은 `board/tickets/_template.md` 로 가고 wiki 틀을 되살리지 않는다. 같은 틀이 이미 board 에 있으면 계획 줄이 없다.

use crate::common;

use common::update_home::{write, UpdateHome, CLAUDE_NOT_ON_PATH, CONF};
use pm_core::install_rules::Weight;
use pm_infra::shipped::template_files;

const WIKI_TEMPLATE: &str = ".project_manager/wiki/tickets/_template.md";
const BOARD_TEMPLATE: &str = ".project_manager/board/tickets/_template.md";
const BOARD_STATES: [&str; 4] = ["open", "claimed", "blocked", "done"];

fn board_home(tag: &str) -> UpdateHome {
    let home = UpdateHome::new(tag, CONF);
    for state in BOARD_STATES {
        std::fs::create_dir_all(home.path(&format!(".project_manager/board/tickets/{state}"))).unwrap();
    }
    home
}

#[test]
fn board_separated_home_gets_ticket_template_in_board() {
    let shipped = template_files("claude_code", Weight::Full).unwrap().into_iter().find(|(rel, _)| rel == WIKI_TEMPLATE).expect("출하 티켓 틀").1;

    let home = board_home("update-board");
    let preview = home.pm(&["update", "--finish", "--dry-run"]);
    assert_eq!(preview.code, 0, "{}", preview.err);
    assert!(preview.out.contains(&format!("  [new] {}\n", BOARD_TEMPLATE)), "{}", preview.out);
    assert!(!preview.out.contains("wiki/tickets/_template.md") && !preview.out.contains(WIKI_TEMPLATE), "{}", preview.out);

    let run = home.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(std::fs::read(home.path(BOARD_TEMPLATE)).unwrap(), shipped.bytes);
    assert!(!home.path(WIKI_TEMPLATE).exists(), "board 분리 홈에 wiki 틀을 되살렸다");
    home.commit();
    let again = home.pm(&["update", "--finish"]);
    let unchanged = format!("{}최신 — 변경 없음.\n", home.install_lines(&["update", "--finish"]));
    assert_eq!((again.code, again.out.as_str(), again.err.as_str()), (0, unchanged.as_str(), CLAUDE_NOT_ON_PATH));

    // 같은 틀이 이미 board 에 있는 다른 홈: 그 틀의 계획 줄이 없다.
    let ready = board_home("update-board-ready");
    write(&ready.path(BOARD_TEMPLATE), shipped.bytes);
    let preview = ready.pm(&["update", "--finish", "--dry-run"]);
    assert_eq!(preview.code, 0, "{}", preview.err);
    assert!(!preview.out.contains("tickets/_template.md") && !preview.out.contains(BOARD_TEMPLATE), "{}", preview.out);
}

/// Python `test_pm_update.py::test_dry_run_legacy_ships_wiki_template`·`test_plan_writes_template_to_wiki_when_legacy` — `board/tickets` 폴더가
/// 없는 홈(board 를 나누지 않은 홈, `board/` 만 있어도 같다)의 갱신 계획은 티켓 틀을 `wiki/tickets/_template.md` 로 내고 board 자리로 옮기지
/// 않는다.
#[test]
fn non_separated_home_keeps_ticket_template_in_wiki() {
    for (tag, bare_board) in [("update-wiki", false), ("update-wiki-bare-board", true)] {
        let home = UpdateHome::new(tag, CONF);
        if bare_board {
            std::fs::create_dir_all(home.path(".project_manager/board")).unwrap();
        }
        let preview = home.pm(&["update", "--finish", "--dry-run"]);
        assert_eq!(preview.code, 0, "{tag}: {}", preview.err);
        assert!(preview.out.contains(&format!("  [new] {WIKI_TEMPLATE}\n")), "{tag}: {}", preview.out);
        assert!(!preview.out.contains(BOARD_TEMPLATE), "{tag}: {}", preview.out);
    }
}
