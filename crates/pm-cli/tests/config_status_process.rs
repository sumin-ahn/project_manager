//! 실제 실행 파일 `pm --home <홈> config status|whoami` 시험(R3-06 설계 6.3절·8장): 홈 git 최상위 확인(D4), `--with-remote` 사용 오류,
//! 기계 JSON 한 줄, 새 홈의 빈 슬롯 목록. 절과 값은 `config_status::tests` 가 본다.

mod common;
mod slot_home;

use slot_home::{Layout, SlotHome};

const HOME_GITIGNORE: &str = "/work/\n/.repos/\n/.project_manager/.local/\n";

fn home_git(home: &SlotHome) {
    std::fs::write(home.home.join(".gitignore"), HOME_GITIGNORE).unwrap();
    home.git(&home.home, &["init", "-q", "-b", "main"]);
    home.git(&home.home, &["add", "-A"]);
    home.git(&home.home, &["commit", "-q", "-m", "home"]);
}

/// `test_status_json_git_section_is_null_outside_git`(바꿔 옮김 D4) — git 이 아닌 홈의 `status --json` 은 rc 1, 표준 출력 없음,
/// `[중단] PM 홈이 git 저장소가 아닙니다`. 텍스트 `status` 는 홈 git 을 보지 않는다(rc 0).
#[test]
fn json_refuses_a_home_outside_git() {
    let home = SlotHome::new("status-nogit", Layout::A);
    let run = home.pm(&["config", "status", "--json"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert!(run.err.starts_with("[중단] PM 홈이 git 저장소가 아닙니다: "), "{}", run.err);
    assert_eq!(home.pm(&["config", "status"]).code, 0);
}

/// `test_scope_flags_without_json_are_usage_error`(2펼침, 바꿔 옮김) — `--with-remote`·`--with-board`(R4-10 이 등록) 는 `--json` 없이
/// rc 2 와 사용 안내.
#[test]
fn scope_flags_without_json_are_usage_errors() {
    let home = SlotHome::new("status-usage", Layout::N);
    let run = home.pm(&["config", "status", "--with-remote"]);
    assert_eq!((run.code, run.out.as_str()), (2, ""));
    assert_eq!(run.err, "[중단] --with-remote 은 `--json` 과 함께만 쓴다 — 텍스트 출력에는 그 절이 없다. `pm-config status --json --with-remote` 로 다시 실행하라.\n");
    let run = home.pm(&["config", "status", "--with-board"]);
    assert_eq!((run.code, run.out.as_str()), (2, ""));
    assert_eq!(run.err, "[중단] --with-board 은 `--json` 과 함께만 쓴다 — 텍스트 출력에는 그 절이 없다. `pm-config status --json --with-board` 로 다시 실행하라.\n");
}

/// `test_a_fresh_home_lists_no_work_folder`(바꿔 옮김: 새 git 홈에 `pm board init` 뒤) — 슬롯 목록이 비고 홈 자신을 행으로 지어내지 않는다.
/// 기계 JSON 은 UTF-8 한 줄이다(한글 task 이름이 escape 없이 실린다).
#[test]
fn fresh_home_json_has_no_slots() {
    let home = SlotHome::new("status-fresh", Layout::N);
    home_git(&home);
    home.ok(&["board", "init"]);
    home.ok(&["config", "task", "new", "작업"]);
    let run = home.ok(&["config", "status", "--json"]);
    assert!(run.out.ends_with('\n') && run.out.matches('\n').count() == 1, "{}", run.out);
    assert!(run.out.contains("\"slots\": [], ") && run.out.contains("\"name\": \"작업\""), "{}", run.out);
    let run = home.ok(&["config", "whoami"]);
    assert!(run.out.contains("(대여 없음 — 아직 worktree 슬롯이 생성되지 않음)"), "{}", run.out);
}
