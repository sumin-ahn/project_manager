//! 실제 실행 파일 `pm --home <홈> worktree …` 시험(설계 11.4절). 출력 글·거절·정체성 해소는 단위 시험 `worktree_cmd::tests` 가 보고,
//! 여기서는 submodule 이 있는 실제 슬롯에서 `dev`·`sync`·`status` 의 submodule 줄과, 프로세스를 넘는 `switch`·`record` 차례를 본다.

mod common;
mod slot_home;

use slot_home::{Layout, SlotHome};

/// submodule `vendor/sub` 이 있는 원격을 등록하고 task t1 이 빌린 work/code_1 을 둔 홈.
fn home_with_submodule(tag: &str) -> SlotHome {
    let home = SlotHome::new(tag, Layout::N);
    let remote = home.code_remote_with_submodule("code-remote");
    home.ok(&["config", "repo", "add", "code", "--git", remote.to_str().unwrap()]);
    home.task("t1");
    home.ok(&["config", "worktree", "add", "code", "--task", "t1", "--user-ack", "code"]);
    assert!(home.slot("work/code_1/vendor/sub/s.txt").exists());
    home
}

/// `test_main_dev_dispatches_to_dev_backbone`, `test_main_dev_failure_returns_rc1` — `dev --repo code --slot 1` 은 기록 행의 슬롯에서
/// submodule 을 새 브랜치에 올리고 0, git 이 거절한 브랜치 이름은 받은 글과 함께 1. 그 뒤 `sync` 는 브랜치 위 submodule 을 건너뛰고
/// `status` 는 submodule 줄을 쓴다.
#[test]
fn dev_sync_and_status_on_a_real_submodule() {
    let home = home_with_submodule("wt-dev");
    let run = home.ok(&["worktree", "dev", "vendor/sub", "devb", "--repo", "code", "--slot", "1"]);
    assert_eq!(run.out, "✓ 슬롯 work/code_1 · submodule vendor/sub → dev 브랜치 'devb' (on-branch·이후 selective resync 가 이 submodule 을 skip).\n");
    assert_eq!(home.git(&home.slot("work/code_1/vendor/sub"), &["branch", "--show-current"]).trim(), "devb");
    let run = home.pm(&["worktree", "dev", "vendor/sub", "bad..name", "--repo", "code", "--slot", "1"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[중단] 슬롯 work/code_1 · submodule 'vendor/sub' 을 dev 브랜치 'bad..name' 로 지정 실패 (rc=128): "), "{}", run.err);
    let run = home.ok(&["worktree", "sync", "--repo", "code", "--slot", "1"]);
    assert!(run.out.ends_with("✓ 슬롯 work/code_1 재동기 완료 (skip/경고 사유는 위 stderr 참조).\n"), "{}", run.out);
    assert_eq!(home.git(&home.slot("work/code_1/vendor/sub"), &["branch", "--show-current"]).trim(), "devb", "브랜치 위 submodule 은 건너뛴다");
    let run = home.ok(&["worktree", "status", "code_1"]);
    assert!(run.out.contains("  submodule "), "{}", run.out);
}

/// 프로세스를 넘는 차례: `switch` 로 브랜치를 옮긴 뒤 손으로 커밋하면 다음 `record` 가 새 head 를 기록한다. 다른 작업 폴더가 쥔
/// 브랜치로의 `switch` 는 1 이고 작업 폴더가 그대로다
/// (`test_real_git_switch_refuses_branch_checked_out_by_other_worktree`).
#[test]
fn switch_then_record_across_processes() {
    let home = home_with_submodule("wt-switch");
    home.ok(&["config", "worktree", "add", "code", "--task", "t1", "--user-ack", "code"]);
    home.ok(&["worktree", "switch", "code_1", "feat-x"]);
    let slot = home.slot("work/code_1");
    std::fs::write(slot.join("top.txt"), "changed\n").unwrap();
    home.git(&slot, &["commit", "-q", "-am", "change"]);
    let head = home.git(&slot, &["rev-parse", "HEAD"]);
    let run = home.ok(&["worktree", "record", "code_1"]);
    assert!(run.out.contains(&format!("head=`{}`", &head[..12])), "{}", run.out);
    let before = home.git(&home.slot("work/code_2"), &["rev-parse", "HEAD"]);
    let run = home.pm(&["worktree", "switch", "code_2", "feat-x"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert_eq!(home.git(&home.slot("work/code_2"), &["rev-parse", "HEAD"]), before);
    assert_eq!(home.git(&home.slot("work/code_2"), &["branch", "--show-current"]), "");
}
