//! 실제 실행 파일 `pm --home <홈> config …` 의 슬롯 명령 시험(설계 11.4절): `worktree add`·`alloc`·`release`·`worktree remove`·
//! `worktree prune-stale` 의 실제 git 흐름, 승인 인자, 닫힌 표준 출력(설계 D2). 출력 글과 거절
//! 갈래는 단위 시험 `config_slots::tests` 가 본다.

use crate::slot_home;

use slot_home::{Layout, SlotHome};
use std::process::Stdio;

/// 실행 파일 경로의 승인(인자 `--user-ack` 가 승인 확인까지 가는지): 값이 없으면 슬롯·대여 행이 생기지 않고, 맞는 값이면 생긴다.
/// 제거도 같다. 승인 글과 값 대조 갈래는 `config_slots::tests::worktree_add_requires_the_repo_ack`·`worktree_remove_flow` 가 본다.
#[test]
fn ack_gates_creation_and_removal() {
    let home = SlotHome::new("slots-ack", Layout::N);
    home.registered("code");
    let run = home.pm(&["config", "worktree", "add", "code"]);
    assert_eq!(run.code, 1);
    assert!(!home.slot("work/code_1").exists() && !home.leases().contains("work/code_1"));
    home.ok(&["config", "worktree", "add", "code", "--user-ack", "code"]);
    assert!(home.slot("work/code_1/top.txt").exists() && home.leases().contains("\"work/code_1\""));
    let run = home.pm(&["config", "worktree", "remove", "work/code_1"]);
    assert_eq!(run.code, 1);
    assert!(home.slot("work/code_1").exists());
}

/// 등록하지 않은 저장소는 승인 값을 보기 전에 까닭과 등록하는 명령으로 멈춘다. 등록한 저장소는 승인을 묻는다.
#[test]
fn an_unregistered_repository_is_refused_before_the_approval() {
    let home = SlotHome::new("slots-unregistered", Layout::N);
    home.registered("code");
    home.task("t1");
    let state = || (home.leases(), std::fs::read_to_string(home.areas()).unwrap(), home.board_commits(), home.slot("work").exists());
    let before = state();
    for args in [
        &["config", "alloc", "shop", "--task", "t1"][..],
        &["config", "worktree", "add", "shop"],
        &["config", "worktree", "add", "shop", "--user-ack", "shop"],
    ] {
        let run = home.pm(args);
        assert_eq!((run.code, run.err.as_str()), (1, "[중단] 저장소 shop 을 등록하지 않았다. 먼저 등록한다: pm config repo add shop --git <주소>\n"), "{args:?}");
        assert!(state() == before, "{args:?}");
    }
    let remote = home.code_remote("shop-remote");
    home.ok(&["config", "repo", "add", "shop", "--git", remote.to_str().unwrap()]);
    let run = home.pm(&["config", "worktree", "add", "shop"]);
    assert!(run.code == 1 && run.err.contains("사용자 명시 승인이 필요하다"), "{}", run.err);
    home.ok(&["config", "worktree", "add", "shop", "--user-ack", "shop"]);
}

/// 슬롯 한 생애: 만들기 → task 대여 → 반납 → 제거(대여 행과 작업 폴더, bare 의 worktree 등록이 사라진다) → 사라진 폴더의 행 정리.
#[test]
fn slot_life_cycle_with_real_git() {
    let home = SlotHome::new("slots-life", Layout::N);
    home.registered("code");
    home.task("t1");
    home.ok(&["config", "worktree", "add", "code", "--user-ack", "code"]);
    home.ok(&["config", "worktree", "add", "code", "--user-ack", "code"]);
    let run = home.ok(&["config", "alloc", "code", "--task", "t1"]);
    assert!(run.out.starts_with("✓ 슬롯 대여: work/code_1 (repo=code · task=t1) → "), "{}", run.out);
    home.ok(&["config", "release", "work/code_1", "--task", "t1"]);
    let run = home.ok(&["config", "worktree", "remove", "work/code_1", "--user-ack", "work/code_1"]);
    assert!(run.out.contains("✓ 슬롯 'work/code_1' 제거"), "{}", run.out);
    assert!(!home.slot("work/code_1").exists() && !home.leases().contains("\"work/code_1\""));
    let worktrees = home.git(&home.bare("code"), &["worktree", "list", "--porcelain"]);
    assert!(!worktrees.contains("work/code_1") && worktrees.contains("work/code_2"), "{worktrees}");
    std::fs::remove_dir_all(home.slot("work/code_2")).unwrap();
    let run = home.ok(&["config", "worktree", "prune-stale"]);
    assert_eq!(run.out, "✓ dangling 기록 항목 1개 정리 (worktree 부재·이미 사라진 기록): work/code_2\n");
    assert!(!home.leases().contains("work/code_2"));
}

/// 설계 D2(대조 알려진 차이): 표준 출력이 닫힌 `worktree add` 는 Rust 에서 슬롯을 만들고 0 이다(출력 쓰기 실패는 버린다).
#[test]
fn closed_stdout_still_creates_the_slot() {
    let home = SlotHome::new("slots-closed", Layout::N);
    home.registered("code");
    #[cfg(unix)]
    let stdout = closed_pipe();
    #[cfg(not(unix))]
    let stdout = Stdio::piped();
    let mut child = home.command(&["config", "worktree", "add", "code", "--user-ack", "code"]).stdout(stdout).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
    assert!(home.slot("work/code_1/top.txt").exists() && home.leases().contains("\"work/code_1\""));
}

/// 읽는 쪽을 닫은 파이프의 쓰는 쪽(Unix). 묶은 실행 파일에서는 다른 시험 스레드가 fork 한 자식이 exec 전까지 읽는 쪽 사본을 쥘 수
/// 있어, 쓰기가 BrokenPipe 로 끝나(읽는 쪽이 모두 사라져) 확인된 뒤에 `pm` 의 표준 출력으로 준다.
#[cfg(unix)]
fn closed_pipe() -> Stdio {
    use std::io::Write;
    let (reader, mut writer) = std::io::pipe().unwrap();
    drop(reader);
    let started = std::time::Instant::now();
    loop {
        match writer.write(b"\n") {
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => return writer.into(),
            Ok(_) => assert!(started.elapsed() < std::time::Duration::from_secs(120), "읽는 쪽이 사라지기를 기다리다 시간이 다 됐다"),
            Err(error) => panic!("파이프 쓰기 실패: {error}"),
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
