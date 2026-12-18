//! 실제 실행 파일 `pm --home <홈> config init` 시험(R6-02 설계 8.2절): board init 을 같은 프로세스에서 부른 뒤 설치 기록의 하네스
//! 카드를 그린다. 기록 읽기·카드 자리 확인은 board init 앞이라 거절이면 홈이 그대로다(D20). 그리기 오류는 `[중단]` 줄과 1, 인자 해석
//! 오류는 clap 꼴과 2(D14). 카드 글의 갈래는 `pm_infra::agent_cards::tests` 가 본다.

use crate::slot_home;

use slot_home::{Layout, SlotHome};

const HOME_GITIGNORE: &str = "/work/\n/.repos/\n/.project_manager/.local/\n";
const LOCAL_CONF: &str = ".project_manager/local.conf";
const RECEIPT: &str = ".project_manager/install.json";
const CLAUDE_CARDS: [&str; 5] = ["architect.md", "code-reviewer.md", "developer-hard.md", "developer.md", "researcher.md"];
const DRAWN_LINE: &str = "  ✓ 에이전트 카드 5개를 이 PC 의 local.conf 값으로 그렸습니다\n";
const REOPEN_LINE: &str = "Claude·Codex 세션은 새로 열면 새 카드를 쓴다.\n";

/// 설치 기록(claude)을 둔 git 홈(A 꼴: board 는 wiki 안).
fn claude_home(tag: &str) -> SlotHome {
    let home = SlotHome::new(tag, Layout::A);
    std::fs::write(home.home.join(".gitignore"), HOME_GITIGNORE).unwrap();
    std::fs::write(home.home.join(RECEIPT), "{\"schema\": 2, \"harnesses\": [\"claude\"]}\n").unwrap();
    home.git(&home.home, &["init", "-q"]);
    home.git(&home.home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.git(&home.home, &["add", "-A"]);
    home.git(&home.home, &["commit", "-q", "-m", "home"]);
    home
}

fn card(home: &SlotHome, name: &str) -> std::path::PathBuf {
    home.home.join(".claude/agents").join(name)
}

/// `test_init_forwards_verbatim_to_board_main`·`test_config_init_preserves_raw_tokens_and_prog`(바꿔 옮김) — 인자가 board init 에
/// 닿고(`--owner`), board init 출력 뒤에 카드 다섯과 다시 열기 알림이 온다. 다시 돌리면 카드를 쓰지 않는다.
#[test]
fn init_runs_board_init_then_draws_cards() {
    let home = claude_home("cinit-ok");
    let run = home.ok(&["config", "init", "--owner", "me"]);
    assert!(run.out.starts_with("✓ areas.md 등록: repo=home | prefix=(빈 칼럼 · none 카테고리) | owner=me | "), "{}", run.out);
    assert!(run.out.ends_with(&format!("{DRAWN_LINE}{REOPEN_LINE}")), "{}", run.out);
    assert!(home.home.join(LOCAL_CONF).is_file());
    for name in CLAUDE_CARDS {
        let text = std::fs::read_to_string(card(&home, name)).unwrap();
        assert!(!text.contains("{{"), "{name}");
    }
    assert!(!home.home.join(".claude/agents/.gitignore").exists());
    let again = home.ok(&["config", "init"]);
    assert!(!again.out.contains("에이전트 카드"), "{}", again.out);
}

/// `test_init_propagates_board_main_returncode`(바꿔 옮김) — board init 이 거절하면 그 종료로 끝나고 카드를 그리지 않는다.
#[test]
fn board_init_failure_stops_before_cards() {
    let home = claude_home("cinit-board-fail");
    let run = home.pm(&["config", "init", "--prefix", "qa"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(!run.out.contains("에이전트 카드") && !home.home.join(".claude").exists(), "{run:?}");
}

/// 설계 D6·D20 — 손상된 설치 기록은 board init 전에 엔진 오류이고 local.conf·등록부를 쓰지 않는다.
#[test]
fn corrupt_receipt_is_refused_before_board_init() {
    let home = claude_home("cinit-receipt");
    std::fs::write(home.home.join(RECEIPT), "{").unwrap();
    let run = home.pm(&["config", "init"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with("[엔진 오류] InstallReceiptError: 설치 기록 형식이 올바르지 않습니다 ("), "{}", run.err);
    assert!(!home.home.join(LOCAL_CONF).exists() && !home.areas().exists());
}

/// 설계 D2 — 카드 자리가 홈 밖 파일 링크면 board init 전에 거절하고 밖 파일·홈을 바꾸지 않는다.
#[cfg(unix)]
#[test]
fn card_link_is_refused_before_board_init() {
    let home = claude_home("cinit-link");
    let outside = home.tmp.0.join("outside.md");
    std::fs::write(&outside, "밖\n").unwrap();
    std::fs::create_dir_all(home.home.join(".claude/agents")).unwrap();
    std::os::unix::fs::symlink(&outside, card(&home, "developer.md")).unwrap();
    let run = home.pm(&["config", "init"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with("[엔진 오류] UnsafeDestPathError: dst 위치가 symlink 입니다: "), "{}", run.err);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "밖\n");
    assert!(!home.home.join(LOCAL_CONF).exists() && !card(&home, "architect.md").exists());
}

/// 그리기 오류는 `[중단]` 줄과 종료 코드 1 이고 카드를 하나도 쓰지 않는다(board init 은 끝난 뒤다).
#[test]
fn render_error_is_a_stop_line_and_writes_no_card() {
    let home = claude_home("cinit-leak");
    std::fs::write(home.home.join(LOCAL_CONF), "delegate.developer.model=\n").unwrap();
    let run = home.pm(&["config", "init"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("[중단] 에이전트 카드를 그리지 못했습니다: "), "{}", run.err);
    assert!(run.err.trim_end().ends_with("다시 그리는 명령: pm-config init"), "{}", run.err);
    assert!(!home.home.join(".claude").exists());
}

/// 설계 D14 — 도움말은 clap 꼴(`Usage: pm config init`), 모르는 인자는 종료 코드 2 이고 board init 을 돌리지 않는다.
#[test]
fn help_and_unknown_arguments_follow_clap() {
    let home = claude_home("cinit-args");
    let help = home.ok(&["config", "init", "--help"]);
    assert!(help.out.contains("Usage: pm config init [OPTIONS]"), "{}", help.out);
    for args in [&["config", "init", "--bogus"][..], &["config", "init", "--", "--prefix"][..]] {
        let run = home.pm(args);
        assert_eq!(run.code, 2, "{args:?} {run:?}");
        assert!(!home.home.join(LOCAL_CONF).exists() && !home.areas().exists(), "{args:?}");
    }
}
