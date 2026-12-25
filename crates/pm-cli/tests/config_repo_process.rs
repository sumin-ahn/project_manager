//! 실제 실행 파일 `pm --home <홈> config …` 의 `repo add`·`repo list`·`repo protected`·`verify` 시험(설계 11.4절). 홈 B·N·A 는
//! `slot_home` 이 만든다. 단위 시험(`config_repo::tests`, `config_verify::tests`)이 출력 글과 거절을 보고, 여기서는 프로세스 경계에서만
//! 보이는 것(board 커밋과 올리기, 원격 없는 홈, board 폴더 없는 홈, 홈 찾기 앞의 도움말, 두 홈, 다른 프로세스의 잠금)을 본다.

use crate::common;
use crate::slot_home;

use common::{hermetic, Tmp};
use slot_home::{Layout, SlotHome};
use std::io::{BufRead, BufReader};
use std::process::Stdio;

/// 홈 밖에서 인자 없는 `pm config` 는 홈을 찾기 전에 도움말과 1, 그룹만 준 `pm config repo` 는 도움말과 0(설계 D9, PM 확인 P2).
#[test]
fn help_comes_before_home_lookup() {
    let tmp = Tmp::new("cfg-help");
    let outside = tmp.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    for (args, code) in [(&["config"][..], 1), (&["config", "repo"], 0), (&["worktree", "--help"], 0)] {
        let output = hermetic(env!("CARGO_BIN_EXE_pm"), &tmp).args(args).current_dir(&outside).output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}");
        assert!(String::from_utf8(output.stdout).unwrap().contains("\n\nUsage: pm "), "{args:?}");
    }
}

/// 홈 B: 실제 clone 으로 등록(`test_pm_config_repo_add_*` 의 실제 git 갈래), `repo protected` 쓰기와 `verify <저장소> <값>` 은
/// board 커밋 하나씩을 만들어 원격에 올린다.
#[test]
fn board_sync_after_registry_writes_on_home_b() {
    let home = SlotHome::new("cfg-b", Layout::B);
    home.registered("code");
    assert_eq!(home.board_commits(), 2);
    assert!(home.git(&home.tmp.0.join("board-remote.git"), &["show", "main:areas.md"]).contains("| code |"));
    let run = home.ok(&["config", "repo", "protected", "code", "main,develop"]);
    assert_eq!(run.err, "");
    assert_eq!(home.board_commits(), 3);
    let run = home.ok(&["config", "verify", "code", "command: make check"]);
    assert_eq!(run.out, "✓ areas.md verify 갱신: code  (정하지 않음) → command: make check\n");
    assert_eq!(home.board_commits(), 4);
    assert_eq!(home.git(&home.board(), &["status", "--porcelain"]), "");
    let remote_head = home.git(&home.tmp.0.join("board-remote.git"), &["rev-parse", "main"]);
    assert_eq!(remote_head, home.git(&home.board(), &["rev-parse", "HEAD"]));
    let list = home.ok(&["config", "repo", "list"]);
    assert!(list.out.contains("code  ") && list.out.contains("main,develop") && list.out.contains("command: make check"), "{}", list.out);
    // R7-06: `repo add` 가 보호 훅 둘과 bare `core.hooksPath` 를 두고, `repo protected` 쓰기는 훅을 다시 쓰지 않는다.
    let hooks = home.home.join(".project_manager").join(".local").join("repo-hooks").join("code");
    assert!(hooks.join("pre-push").is_file() && hooks.join("pre-commit").is_file());
    let bare = home.home.join(".repos/code.git");
    let wired = home.git(&bare, &["--git-dir", bare.to_str().unwrap(), "config", "--file", bare.join("config").to_str().unwrap(), "--get", "core.hooksPath"]);
    assert_eq!(wired.trim_end(), hooks.to_str().unwrap());
}

/// 원격에 닿지 못하면 등록부가 그대로고 종료 1 이다. 원격이 돌아온 뒤 같은 명령은 받아 둔 bare 에서 이어 끝난다.
#[test]
fn repo_add_with_an_unreachable_board_remote_leaves_no_row() {
    let home = SlotHome::new("cfg-away", Layout::B);
    let remote = home.code_remote("code-remote");
    let (board, away) = (home.tmp.0.join("board-remote.git"), home.tmp.0.join("away.git"));
    std::fs::rename(&board, &away).unwrap();
    let add = ["config", "repo", "add", "code", "--git", remote.to_str().unwrap()];
    let run = home.pm(&add);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("원격에 닿지 못했다. 바뀐 것은 없다"), "{}", run.err);
    assert!(!home.areas().exists() && home.bare("code").is_dir());
    std::fs::rename(&away, &board).unwrap();
    home.ok(&add);
    assert!(std::fs::read_to_string(home.areas()).unwrap().contains("| code |"));
}

/// 홈 N(board 원격 없음): 쓰기는 커밋까지 하고 그렇다고 적는다.
#[test]
fn home_without_board_remote_stops_at_the_commit() {
    let home = SlotHome::new("cfg-n", Layout::N);
    home.registered("code");
    let run = home.ok(&["config", "repo", "protected", "code", "main"]);
    assert_eq!(run.err, "");
    assert!(run.out.ends_with(" (원격이 없어 커밋까지)\n"), "{}", run.out);
    assert_eq!(home.board_commits(), 3);
}

/// `test_pm_config_repo_add_writes_board_resolved_areas_legacy`(홈 A): board 폴더가 없으면 등록부는 `.project_manager/areas.md` 다.
/// 등록부는 PM 홈 저장소에 커밋한다.
#[test]
fn board_less_home_writes_the_legacy_registry() {
    let home = SlotHome::new("cfg-a", Layout::A);
    home.registered("code");
    assert!(home.areas().exists() && !home.home.join(".project_manager/wiki/areas.md").exists());
    let run = home.ok(&["config", "repo", "protected", "code", "main"]);
    assert_eq!(run.err, "");
    assert!(std::fs::read_to_string(home.areas()).unwrap().contains("| code |  | "));
}

/// `test_s8c_two_homes_repo_list_reads_each_registry` — 홈마다 자기 등록부만 읽고 바꾸지 않는다.
#[test]
fn two_homes_list_their_own_registry() {
    let homes = [SlotHome::new("cfg-two-a", Layout::N), SlotHome::new("cfg-two-b", Layout::N)];
    for (home, name) in homes.iter().zip(["alpha", "beta"]) {
        std::fs::write(
            home.areas(),
            format!("| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n| {name} | | | | | main | | |\n"),
        )
        .unwrap();
    }
    for (index, name, other) in [(0, "alpha", "beta"), (1, "beta", "alpha"), (1, "beta", "alpha"), (0, "alpha", "beta")] {
        let before = std::fs::read(homes[index].areas()).unwrap();
        let run = homes[index].ok(&["config", "repo", "list"]);
        assert!(run.out.contains(name) && !run.out.contains(other), "{}", run.out);
        assert_eq!(std::fs::read(homes[index].areas()).unwrap(), before);
    }
}

/// `test_ticket_copy_exclude_append_holds_a_lock`: 제외 규칙 쓰기는 bare 의 `info/pm-exclude.lock` 을 잡는다. 시험 프로세스가 잠금을
/// 쥔 동안 띄운 `repo add`(이미 등록·bare 있음, 원격을 치워 fetch 경고가 표준 오류에 먼저 나온다)는 경고 뒤 잠금에서 기다리고,
/// 잠금을 놓으면 규칙 한 줄로 끝난다. 잠금 자리가 폴더면 잠그지 못해 엔진 오류다(잠금을 거치지 않는 구현은 이 갈래에서 0 이 된다).
#[test]
fn ticket_copy_exclude_waits_for_the_bare_lock() {
    let home = SlotHome::new("cfg-lock", Layout::N);
    let remote = home.registered("code");
    let exclude = home.bare("code").join("info/exclude");
    std::fs::write(&exclude, "# git default\n").unwrap();
    let moved = home.tmp.0.join("moved-remote");
    std::fs::rename(&remote, &moved).unwrap();
    let lock = home.bare("code").join("info/pm-exclude.lock");
    let (sender, receiver) = std::sync::mpsc::channel::<()>();
    let (held_sender, held_receiver) = std::sync::mpsc::channel::<()>();
    let holder = {
        let lock = lock.clone();
        std::thread::spawn(move || {
            pm_infra::fs::exclusive_file_lock(&lock, pm_infra::fs::DEFAULT_LOCK_MODE, || {
                held_sender.send(()).unwrap();
                receiver.recv().unwrap();
                Ok(())
            })
            .unwrap();
        })
    };
    held_receiver.recv().unwrap();
    let mut child = home.command(&["config", "repo", "add", "code"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut first = String::new();
    stderr.read_line(&mut first).unwrap();
    assert!(first.starts_with("[경고] bare `git -C ") && first.contains(" fetch origin` 실패"), "{first}");
    assert_eq!(std::fs::read_to_string(&exclude).unwrap(), "# git default\n", "잠금을 쥔 동안은 쓰지 않는다");
    sender.send(()).unwrap();
    holder.join().unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
    assert_eq!(
        std::fs::read_to_string(&exclude).unwrap(),
        "# git default\n# pm delegate ticket copy run-dir (engine-owned)\n/.project_manager/.local/\n"
    );
    std::fs::rename(&moved, &remote).unwrap();
    std::fs::write(&exclude, "").unwrap();
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir_all(&lock).unwrap();
    let run = home.pm(&["config", "repo", "add", "code"]);
    assert_eq!(run.code, 1, "{}{}", run.out, run.err);
    // 폴더를 파일로 여는 오류의 이름은 OS 를 따른다(Linux `IsADirectoryError`, Windows `PermissionError` 의 WinError 5).
    assert!(run.err.starts_with("[엔진 오류] ") && run.err.contains("pm-exclude.lock"), "{}", run.err);
    assert_eq!(std::fs::read_to_string(&exclude).unwrap(), "");
}

/// 다른 PC 가 같은 저장소를 먼저 등록했으면 행을 더하지 않고 이 PC 의 bare 와 보호 훅만 갖춘다. 대소문자만 다른 이름이면 멈춘다.
#[test]
fn two_pcs_adding_the_same_repo_leave_one_row() {
    let home = SlotHome::new("cfg-two-pcs", Layout::B);
    let remote = home.code_remote("code-remote");
    let other = home.tmp.0.join("other");
    let board = home.tmp.0.join("board-remote.git");
    home.git(&home.tmp.0, &["clone", "-q", "-b", "main", board.to_str().unwrap(), other.to_str().unwrap()]);
    let row = |name: &str| format!("| {name} | | {} | | | main | | |\n", remote.display());
    let head = "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n";
    let push = |text: &str| {
        std::fs::write(other.join("areas.md"), text).unwrap();
        for args in [&["add", "-A"][..], &["commit", "-q", "-m", "other"], &["push", "-q"]] {
            home.git(&other, args);
        }
    };
    push(&format!("{head}{}", row("code")));
    let git = remote.to_str().unwrap();
    let run = home.ok(&["config", "repo", "add", "code", "--git", git]);
    assert!(run.out.contains("✓ repo 'code' 이미 areas.md 등록됨 — 등록 건너뜀.") && !run.out.contains("✓ areas.md 등록:"), "{run:?}");
    assert_eq!(std::fs::read_to_string(home.areas()).unwrap().matches("| code |").count(), 1);
    assert!(home.bare("code").is_dir() && home.home.join(".project_manager/.local/repo-hooks/code/pre-push").is_file());
    home.ok(&["config", "repo", "protected", "code", "main"]);
    home.git(&other, &["pull", "-q"]);
    push(&format!("{}{}", std::fs::read_to_string(other.join("areas.md")).unwrap(), row("Shop")));
    let run = home.pm(&["config", "repo", "add", "shop", "--git", git]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("대소문자만 다르다") && run.err.contains("등록과 훅은 하지 않았다"), "{}", run.err);
    assert!(!home.home.join(".project_manager/.local/repo-hooks/shop").exists());
}
