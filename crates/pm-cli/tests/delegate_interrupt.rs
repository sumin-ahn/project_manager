//! `pm delegate` 의 Ctrl+C(설계 5.4절, D5). 실행 파일 `pm` 을 띄우고 SIGINT 를 부모에게 보낸다(Unix 만).
#![cfg(unix)]

mod common;
mod delegate_support;

use delegate_support::DelegateHome;
use pm_pycompat::pyjson::JValue;

/// 시도 중 Ctrl+C(R12·R13·R37) — 가짜 하네스가 부모 `pm` 에 SIGINT 를 보내고 잔다. 종료 130, 한 줄 글과 raw 경로, 기록 미마감,
/// 끝 정리(돌려받기 줄)는 하고 남은 프로세스 0. Python 시험 `test_keyboard_interrupt_kills_the_tree` 를 바꿔 옮김(D5).
#[test]
fn interrupt_during_an_attempt_exits_130_and_still_cleans_up() {
    let home = DelegateHome::new("sigint");
    home.modes(&["hang"]);
    home.actions(&["sigint_parent\t-"]);
    let run = home.run("architect", &["--ticket", "T-0001"]);
    assert_eq!(run.code, 130, "{}", run.err);
    assert!(run.err.contains("오류: 위임 중단(Ctrl+C) — 하네스 프로세스 트리를 끊었습니다(raw 기록은 마감하지 않습니다). raw: "), "{}", run.err);
    assert!(run.err.contains("[pm-delegate] ticket collect: unchanged · "), "{}", run.err);
    let rows = home.raw_rows();
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0].get("finished_at"), None | Some(JValue::Null)), "{:?}", rows[0]);
    assert!(home.live_pids().is_empty(), "{:?}", home.live_pids());
}

/// 띄우기 전 Ctrl+C — board 준비 커밋(`ticket-prepare`) 뒤에만 부모 `pm` 에 SIGINT 를 보내는 git 감싸개를 PATH 앞에 둔다. 환불(board
/// `ticket-abandon`), raw 기록 없음, 하네스 0, 종료 130. Python `test_check_refund_original_control_exception_still_propagates_when_cleanup_succeeds`
/// 를 바꿔 옮김.
#[test]
fn interrupt_before_launch_refunds_and_exits_130() {
    use std::os::unix::fs::PermissionsExt;
    let home = DelegateHome::new("sigint-early");
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|dir| dir.join("git")).find(|path| path.is_file()).unwrap();
    let wrapper = home.bin.join("git");
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\n'{}' \"$@\"\nrc=$?\ncase \"$*\" in *commit*ticket-prepare*) kill -INT $PPID ;; esac\nexit $rc\n", git.display()),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = home.run("architect", &["--ticket", "T-0001"]);
    assert_eq!(run.code, 130, "{}", run.err);
    assert!(run.err.contains("[pm-delegate] 위임 이탈(거부/예외) 후 ticket 예약 환불: board_removed=true"), "{}", run.err);
    assert!(run.err.contains("오류: 위임 중단(Ctrl+C) — 하네스를 띄우기 전에 멈췄습니다."), "{}", run.err);
    assert_eq!((home.calls(), home.raw_rows().len()), (0, 0));
    assert!(home.flow.board_log()[0].contains("ticket-abandon"), "{:?}", home.flow.board_log());
}

/// 범위 감시 시작 중의 Ctrl+C — 범위 감시의 `status --porcelain=v2` 뒤에만 부모 `pm` 에 SIGINT 를 보내는 git 감싸개. 하네스를 띄우기 전이므로
/// 환불(예약 0, run-dir 0) 뒤 130 이다(설계 표 5-2, 리뷰 F-006).
#[test]
fn interrupt_during_scope_audit_start_refunds_and_exits_130() {
    use std::os::unix::fs::PermissionsExt;
    let home = DelegateHome::new("sigint-audit");
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|dir| dir.join("git")).find(|path| path.is_file()).unwrap();
    let wrapper = home.bin.join("git");
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\n'{}' \"$@\"\nrc=$?\ncase \"$*\" in *status*--porcelain=v2*) kill -INT $PPID ;; esac\nexit $rc\n", git.display()),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = home.run("architect", &["--ticket", "T-0001"]);
    assert_eq!(run.code, 130, "{}", run.err);
    assert!(run.err.contains("[pm-delegate] 위임 이탈(거부/예외) 후 ticket 예약 환불: board_removed=true"), "{}", run.err);
    assert!(run.err.contains("오류: 위임 중단(Ctrl+C) — 하네스를 띄우기 전에 멈췄습니다."), "{}", run.err);
    assert_eq!((home.calls(), home.raw_rows().len()), (0, 0));
    assert_eq!(home.flow.round_names("T-0001"), Vec::<String>::new());
    assert_eq!(home.flow.copies(), Vec::<String>::new());
}
