//! 실제 실행 파일 `pm --home <홈> board init` 시험(R3-06 설계 7장): 새 local.conf 235바이트(`runtime.py` 줄 없음), PM 홈 pre-push 훅(R7-06), git
//! 아닌 홈의 거절(D5), 읽지 못하는 local.conf 홈의 부분 init 없음(D7), submodule 홈의 `ignore = all` 과 누출 0, board git 을 dirty 로 두지 않음.
//! 출력 글과 갈래는 `board_init::tests` 가 본다.

use crate::slot_home;

use slot_home::{Layout, SlotHome};

const HOME_GITIGNORE: &str = "/work/\n/.repos/\n/.project_manager/.local/\n";
/// 클론마다 다른 파일(생성 홈의 `.gitignore` 와 같다).
const PER_CLONE_IGNORE: &str = "/.project_manager/local.conf\n/.project_manager/wiki/pm_state.md\n/.project_manager/wiki/board.md\n";
const LOCAL_CONF: &str = ".project_manager/local.conf";

fn home_git(home: &SlotHome) {
    std::fs::write(home.home.join(".gitignore"), HOME_GITIGNORE).unwrap();
    home.git(&home.home, &["init", "-q"]);
    home.git(&home.home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.git(&home.home, &["add", "-A"]);
    home.git(&home.home, &["commit", "-q", "-m", "home"]);
}

/// `test_init_absent_writes_full_default`(실행 파일 몫) — 새 local.conf 는 235바이트, PM 홈 pre-push 훅(짧은 훅 파일, R7-06)을 쓴다,
/// pm_state 를 만든다.
/// `test_init_leaves_board_clean_and_claim_not_blocked` — board git 홈(B)에서 init 뒤 board 작업 트리가 깨끗하다(등록부는 커밋·올림).
#[test]
fn fresh_init_bytes_and_clean_board() {
    let home = SlotHome::new("init-fresh", Layout::B);
    home_git(&home);
    let commits = home.board_commits();
    let run = home.ok(&["board", "init", "--task", "pm"]);
    assert!(run.out.starts_with("✓ areas.md 등록: repo=home | prefix=(빈 칼럼 · none 카테고리) | owner=pm | "), "{}", run.out);
    let conf = std::fs::read(home.home.join(LOCAL_CONF)).unwrap();
    assert_eq!(conf.len(), 235);
    assert!(!String::from_utf8(conf).unwrap().contains("runtime.py"));
    let hook = std::fs::read_to_string(home.home.join(".git/hooks/pre-push")).unwrap();
    assert!(hook.starts_with("#!/bin/sh\n# pm pre-push gate (pm 이 쓴 파일. 고치지 말 것)\nexec '") && hook.ends_with(" hook git home-pre-push\n"), "{hook}");
    assert!(run.out.contains("✓ pre-push 훅 설치 — 자기 저장소의 .git/hooks"), "{}", run.out);
    assert!(home.home.join(".project_manager/wiki/pm_state.md").is_file());
    assert_eq!(home.git(&home.board(), &["status", "--porcelain"]), "");
    assert_eq!(home.board_commits(), commits + 1);
}

/// 설계 D5 — git 이 아닌 홈의 첫 init 은 rc 1 이고 등록부·local.conf 를 쓰지 않는다(빈 좌표로 행을 쓰지 않는다).
#[test]
fn init_refuses_a_home_outside_git() {
    let home = SlotHome::new("init-nogit", Layout::A);
    std::fs::remove_dir_all(home.home.join(".git")).unwrap();
    let run = home.pm(&["board", "init"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with("[중단] PM 홈이 git 저장소가 아닙니다: "), "{}", run.err);
    assert!(!home.areas().exists() && !home.home.join(LOCAL_CONF).exists());
}

/// 설계 D7 — UTF-8 이 아닌 local.conf 홈에서 `init --prefix` 는 등록부 칸을 바꾸기 전에 엔진 오류로 멈춘다.
#[test]
fn unreadable_conf_home_changes_nothing() {
    let home = SlotHome::new("init-legacy", Layout::A);
    home_git(&home);
    home.ok(&["board", "init"]);
    let areas = std::fs::read_to_string(home.areas()).unwrap();
    std::fs::write(home.home.join(LOCAL_CONF), b"identity.user=\xff\n").unwrap();
    let run = home.pm(&["board", "init", "--prefix", "qa", "--user-ack", "qa", "--area", "설명"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with("[엔진 오류] UTF-8 오류"), "{}", run.err);
    assert_eq!(std::fs::read_to_string(home.areas()).unwrap(), areas);
}

/// `test_board_submodule_ignore_all_zero_leak`(바꿔 옮김) — board 를 submodule 로 둔 홈에서 init 이 `submodule.<이름>.ignore = all` 을
/// 쓰고, 그 뒤 board 커밋이 홈 `git status` 에 보이지 않으며 `git add -A` 가 board gitlink 를 올리지 않는다.
#[test]
fn submodule_home_gets_ignore_all() {
    let home = SlotHome::new("init-submodule", Layout::B);
    std::fs::write(home.home.join(".gitignore"), format!("{HOME_GITIGNORE}{PER_CLONE_IGNORE}")).unwrap();
    home.git(&home.home, &["init", "-q"]);
    home.git(&home.home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let remote = home.tmp.0.join("board-remote.git");
    home.git(&home.home, &["submodule", "add", "-q", remote.to_str().unwrap(), ".project_manager/board"]);
    home.git(&home.home, &["add", "-A"]);
    home.git(&home.home, &["commit", "-q", "-m", "home"]);
    let run = home.ok(&["board", "init"]);
    assert!(run.out.contains("✓ board submodule ignore=all 설정 (코드 git 누출 0)\n"), "{}", run.out);
    let name = home.git(&home.home, &["config", "-f", ".gitmodules", "--get-regexp", r"^submodule\..*\.path$"]);
    let name = name.split_whitespace().next().unwrap().trim_start_matches("submodule.").trim_end_matches(".path").to_string();
    assert_eq!(home.git(&home.home, &["config", &format!("submodule.{name}.ignore")]), "all\n");
    std::fs::write(home.board().join("advance.txt"), "v2\n").unwrap();
    home.git(&home.board(), &["add", "-A"]);
    home.git(&home.board(), &["commit", "-q", "-m", "board advance"]);
    assert_eq!(home.git(&home.home, &["status", "--porcelain"]), "");
    home.git(&home.home, &["add", "-A"]);
    assert_eq!(home.git(&home.home, &["diff", "--cached", "--name-only"]), "");
}

/// R7-06(옮김 `test_install_leaves_a_hook_without_the_pm_signature`·`test_hook_refuses_hooks_path_outside_own_git` 의 실행 파일 몫, H06·H07) —
/// `board init` 은 서명 없는 남의 pre-push 를 두고 생략 줄을 내며, 자기 `.git` 밖 `core.hooksPath` 에는 쓰지 않는다. 서명 있는 다른
/// 본문은 다시 쓴다.
#[test]
fn init_keeps_a_foreign_hook_and_never_writes_outside_own_git() {
    let home = SlotHome::new("init-hooks", Layout::A);
    home_git(&home);
    let hook = home.home.join(".git/hooks/pre-push");
    std::fs::write(&hook, "#!/bin/sh\necho 남의 훅\n").unwrap();
    let run = home.ok(&["board", "init"]);
    assert_eq!(std::fs::read_to_string(&hook).unwrap(), "#!/bin/sh\necho 남의 훅\n");
    assert!(run.err.contains("pre-push 훅: 설치 생략 — 이미 있는 pre-push 가 PM 훅이 아니라 그대로 둡니다("), "{}", run.err);
    assert!(!run.out.contains("✓ pre-push 훅 설치"), "{}", run.out);
    std::fs::write(&hook, "#!/bin/sh\n# pm pre-push gate rev 5\n").unwrap();
    let run = home.ok(&["board", "init"]);
    assert!(run.out.contains("✓ pre-push 훅 설치"), "{}", run.out);
    assert!(std::fs::read_to_string(&hook).unwrap().ends_with(" hook git home-pre-push\n"));
    let outside = home.home.parent().unwrap().join("outside-hooks");
    home.git(&home.home, &["config", "core.hooksPath", outside.to_str().unwrap()]);
    let run = home.ok(&["board", "init"]);
    assert!(run.err.contains("pre-push 훅: 설치 생략 — 해소된 훅 폴더가 자기 `.git` 밖입니다"), "{}", run.err);
    assert!(!outside.join("pre-push").exists());
}
