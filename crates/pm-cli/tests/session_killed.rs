//! 지켜보는 프로세스가 밖에서 강제로 죽은 뒤. 띄운 턴과 전체 시험이 남지 않아 다음 명령이 띄우는 것 하나만 돈다.

use crate::fake_harness::fake_harness_exe;
use crate::session_support::{SessionLab, CLUSTER, PM_SESSION, SLOT};
use std::process::{Child, Stdio};

/// 도는 가짜 하네스의 수.
fn running(lab: &SessionLab) -> usize {
    let entries = std::fs::read_dir(&lab.state).unwrap().map(|entry| entry.unwrap().path());
    entries.filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("alive-") && pm_infra::fs::lock_is_held(path).unwrap()).count()
}

fn watcher(lab: &SessionLab, args: &[&str]) -> Child {
    lab.pm_command(None, args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
}

/// SIGKILL 이나 작업 관리자의 끝내기.
fn killed(mut watcher: Child) {
    watcher.kill().unwrap();
    watcher.wait().unwrap();
}

/// 도는 턴이 함께 끝나고, 보낸 메시지로 뜬 턴 하나만 돈다.
#[test]
fn a_killed_watcher_leaves_no_turn() {
    let mut lab = SessionLab::opened("codex", "killed-turn");
    let pm = lab.pm_session.to_string();
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    lab.allow_watchers();
    let watcher = watcher(&lab, &["session", "watch", &lab.row("developer").id.to_string()]);
    lab.until("첫 턴", || lab.launches().len() == 1 && running(&lab) == 1);
    killed(watcher);
    lab.until("남은 턴의 끝", || running(&lab) == 0);
    lab.join(&lab.launches()[0].session.clone());
    lab.shell(&pm, "pm session send developer '이어서'").ok();
    lab.until("둘째 턴", || lab.launches().len() == 2);
    assert_eq!(running(&lab), 1);
}

/// 시험의 자손까지 함께 끝나고, 기다리던 리뷰는 남아 다음 명령이 다시 띄운다.
#[test]
fn a_killed_test_run_leaves_no_test() {
    let lab = SessionLab::new("killed-tests");
    lab.module("order", &["a/**"], &[], "git --version");
    lab.cluster(&["T-0001"]);
    lab.commit_board("티켓 하나");
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();
    // 시험은 오래 도는 자손을 띄우고 기다린다.
    let long = format!("\"{}\" --sleep-child \"{}\"", fake_harness_exe().display(), lab.state.display());
    let command = if cfg!(windows) { long } else { format!("({long}) & wait") };
    lab.pm(None, &["config", "verify", "shop", &format!("command: {command}")]).ok();
    lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '본다'")).ok();
    assert_eq!(running(&lab), 0);
    lab.allow_tests();
    let watcher = watcher(&lab, &["session", "watch-tests", SLOT]);
    lab.until("시험의 시작", || running(&lab) == 1);
    killed(watcher);
    lab.until("남은 시험의 끝", || running(&lab) == 0);
    assert!(lab.records().leases.iter().any(|lease| !lease.waiting.is_empty()));
}
