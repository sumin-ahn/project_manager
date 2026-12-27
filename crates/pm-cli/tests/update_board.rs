//! board 분리 홈의 갱신(R6-06 수정 F-002, Python `test_plan_writes_template_to_board_when_separated`·`test_plan_template_already_at_board_no_change`·
//! `test_dry_run_board_separated_does_not_revive_wiki_template`·`test_apply_board_separated_writes_template_into_board` 옮김): `.project_manager/board/tickets`
//! 폴더가 있는 홈에서 티켓 틀은 `board/tickets/_template.md` 로 가고 wiki 틀을 되살리지 않는다. 같은 틀이 이미 board 에 있으면 계획 줄이 없다.

use crate::common;

use common::update_home::{write, UpdateHome, CLAUDE_NOT_ON_PATH, CONF};
use common::{bare_remote, git};
use pm_core::adapter_judgment::content_sha256;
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
    let shipped = template_files("claude_code").unwrap().into_iter().find(|(rel, _)| rel == WIKI_TEMPLATE).expect("출하 티켓 틀").1;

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

const RECEIPT: &str = ".project_manager/install.json";
const PIN: &str = ".project_manager/engine.pin";
const TICKET: &str = ".project_manager/board/tickets/open/T-0001-x.md";
const OLD_TEMPLATE: &str = "옛 판의 티켓 틀\n";

/// 첫 PC 가 이미 새 판으로 맞춰 올린 홈의, 아직 옛 판인 둘째 PC. board 는 따로 뗀 git 저장소이고 티켓 틀이 두 판에서 다르다.
fn second_pc(tag: &str) -> UpdateHome {
    let first = board_home(tag);
    let (home_remote, board_remote) = (first.tmp.0.join("home.git"), first.tmp.0.join("board.git"));
    write(&first.path(".gitignore"), b"/.project_manager/.local/\n/.project_manager/board/\n");
    let board = first.path(".project_manager/board");
    git(&first.tmp, &board, &["init", "-q"]);
    git(&first.tmp, &board, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    write(&first.path(TICKET), "본문\n".as_bytes());
    let run = first.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}", run.err);
    // 앞 판의 모습: 틀의 글, 설치 기록의 해시, 맞춘 판 기록.
    let template = std::fs::read(first.path(BOARD_TEMPLATE)).unwrap();
    write(&first.path(BOARD_TEMPLATE), OLD_TEMPLATE.as_bytes());
    let receipt = first.read(RECEIPT);
    assert!(receipt.contains(&content_sha256(&template)));
    write(&first.path(RECEIPT), receipt.replace(&content_sha256(&template), &content_sha256(OLD_TEMPLATE.as_bytes())).as_bytes());
    let me = pm_cli::engine_identity();
    write(&first.path(PIN), first.read(PIN).replace(&format!("version={}", me.version), "version=v0.0.1").as_bytes());
    for (folder, remote) in [(&first.home, &home_remote), (&board, &board_remote)] {
        bare_remote(&first.tmp, remote);
        git(&first.tmp, folder, &["add", "-A"]);
        git(&first.tmp, folder, &["commit", "-q", "--allow-empty", "-m", "old"]);
        git(&first.tmp, folder, &["remote", "add", "origin", remote.to_str().unwrap()]);
        git(&first.tmp, folder, &["push", "-q", "-u", "origin", "main"]);
    }
    let copy = first.tmp.0.join("second");
    crate::bridge_records::copy_tree(&first.home, &copy);
    let run = first.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(std::fs::read(first.path(BOARD_TEMPLATE)).unwrap(), template);
    UpdateHome { tmp: first.tmp, home: copy }
}

/// 첫 PC 가 바꿔 올린 티켓 틀은 둘째 PC 의 사람이 고친 것이 아니다. board 를 받은 뒤 견준다. 그때 board 에서 고치던 글은 그대로다. 스스로 맞추는 명령도 같다.
#[test]
fn a_second_pc_receives_the_board_before_comparing() {
    for (tag, args) in [("update-second", &["update", "--finish"][..]), ("update-second-auto", &["board", "list"])] {
        let home = second_pc(tag);
        if args[0] == "board" {
            // 첫 PC 의 판이 이 PC 의 pm 보다 낮다. 같으면 받는 것만으로 맞춘 판이 되어 견줄 일이 없다.
            let first = home.tmp.0.join("home");
            let pin = std::fs::read_to_string(first.join(PIN)).unwrap();
            write(&first.join(PIN), pin.replace(&format!("version={}", pm_cli::engine_identity().version), "version=v0.0.2").as_bytes());
            git(&home.tmp, &first, &["commit", "-q", "-am", "middle"]);
            git(&home.tmp, &first, &["push", "-q", "origin", "main"]);
        }
        write(&home.path(TICKET), "본문\n고치던 줄\n".as_bytes());
        let run = home.pm(args);
        assert_eq!(run.code, 0, "{tag}\n{}\n{}", run.out, run.err);
        assert!(![&run.out, &run.err].iter().any(|text| text.contains("고친 엔진 소유 파일") || text.contains("[알림] board") || text.contains("_template.md → .pm_import_backups/")), "{tag}\n{}\n{}", run.out, run.err);
        assert_ne!(home.read(BOARD_TEMPLATE), OLD_TEMPLATE);
        assert_eq!((home.read(TICKET).as_str(), git(&home.tmp, &home.path(".project_manager/board"), &["status", "--porcelain"]).as_str()), ("본문\n고치던 줄\n", " M tickets/open/T-0001-x.md\n"));
    }
    // 정말 고친 틀은 백업하고 알린다.
    let home = second_pc("update-second-edited");
    write(&home.path(BOARD_TEMPLATE), "내가 고친 틀\n".as_bytes());
    let run = home.pm(&["update", "--finish"]);
    assert!(run.out.contains("고친 엔진 소유 파일 1개") && run.out.contains(BOARD_TEMPLATE), "{}\n{}", run.out, run.err);
    let kept = home.snapshot().into_iter().any(|(rel, bytes)| rel.starts_with(".pm_import_backups/") && bytes == "내가 고친 틀\n".as_bytes());
    assert!(kept, "{}", run.out);
}

/// board 를 받지 못해도 갱신은 멈추지 않는다. 한 줄로 알린다.
#[test]
fn an_unreachable_board_does_not_stop_the_update() {
    let home = second_pc("update-second-offline");
    git(&home.tmp, &home.path(".project_manager/board"), &["pull", "-q", "--ff-only", "origin", "main"]);
    std::fs::rename(home.tmp.0.join("board.git"), home.tmp.0.join("gone.git")).unwrap();
    let run = home.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(run.err.lines().filter(|line| line.starts_with("[알림] board 를 받지 못했다: ")).count(), 1, "{}", run.err);
}
