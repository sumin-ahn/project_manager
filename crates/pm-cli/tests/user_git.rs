//! 사용자가 터미널에서 한 git 을 처음 만난 `pm` 명령이 알아본다 (ADR-0117). 사용자의 커밋과 변경을 되돌리지 않는다.
//!
//! 리뷰 앞의 커밋은 `session_full_test.rs`, 통합 브랜치에 올리지 않은 커밋은 `finish_publish.rs`, PM 홈과 board 의 올리지 않은 커밋은
//! `record_push.rs`, 태그와 보호 브랜치는 `release_push.rs` 가 본다.

use crate::finish_conflict::{close, ready, someone_changes};
use crate::session_support::{write, SessionLab, BRANCH, CLUSTER, PM_SESSION, SLOT};

fn git(lab: &SessionLab, args: &[&str]) -> String {
    lab.slots.git(&lab.slot(), args).trim().to_string()
}

/// 리뷰 뒤에 사용자가 더한 커밋은 종결이 멈추고 리뷰를 다시 맡기는 줄을 보인다. 커밋은 그대로다.
#[test]
fn a_commit_after_the_review_needs_a_review() {
    let lab = ready("ug-commit", "");
    write(&lab.slot().join("a/hand.txt"), "손으로\n");
    git(&lab, &["add", "-A"]);
    git(&lab, &["commit", "-q", "-m", "문구 수정"]);
    let tip = git(&lab, &["rev-parse", "HEAD"]);
    let told = close(&lab).exits(1);
    assert!(told.contains(&format!("{} 문구 수정", &tip[..8])) && told.contains(&format!("pm session assign code-reviewer {CLUSTER}")), "{told}");
    assert_eq!(git(&lab, &["rev-parse", BRANCH]), tip);
}

/// 슬롯과 통합 폴더에 남긴 변경은 이름을 보이고 멈춘다. 파일은 그대로다.
#[test]
fn changes_left_behind_are_named_and_kept() {
    let lab = ready("ug-left", "");
    let left = lab.slot().join("a/left.txt");
    write(&left, "남긴 것\n");
    for told in [close(&lab).exits(1), lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '글'")).exits(1)] {
        assert!(told.contains("a/left.txt"), "{told}");
    }
    assert_eq!(std::fs::read_to_string(&left).unwrap(), "남긴 것\n");
    std::fs::remove_file(&left).unwrap();
    let integration = lab.slots.tmp.0.join("integration");
    write(&integration.join("a/base.txt"), "통합 폴더의 변경\n");
    let told = close(&lab).exits(1);
    assert!(told.contains("a/base.txt"), "{told}");
    assert_eq!(std::fs::read_to_string(integration.join("a/base.txt")).unwrap(), "통합 폴더의 변경\n");
}

/// 바꾼 브랜치에서는 두 이름과 돌아가는 명령을 보인다. 고치던 변경은 그 명령이 지니고 간다.
#[test]
fn a_switched_branch_is_told_with_the_way_back() {
    let lab = ready("ug-switch", "");
    git(&lab, &["checkout", "-q", "-b", "user/try"]);
    let told = close(&lab).exits(1);
    let back = format!("pm worktree switch {SLOT} {BRANCH}");
    assert!(told.contains("user/try") && told.contains(&back), "{told}");
    lab.shell(PM_SESSION, "pm session assign developer T-0002 '더'").exits(1);
    lab.shell(PM_SESSION, &back).ok();
    assert_eq!(git(&lab, &["branch", "--show-current"]), BRANCH);
    close(&lab).ok();
}

/// 내용이 같은 이력 바꾸기에는 멈추지 않는다.
#[test]
fn rewritten_history_with_the_same_content_goes_on() {
    let lab = ready("ug-rewrite", "");
    let before = git(&lab, &["rev-parse", "HEAD"]);
    git(&lab, &["commit", "-q", "--amend", "-m", "다시 적은 글"]);
    assert_ne!(git(&lab, &["rev-parse", "HEAD"]), before);
    close(&lab).ok();
}

/// 사용자가 하다 만 재배치는 충돌 글로 이어지고, 하다 만 cherry-pick 은 이름을 보이고 사용자에게 맡긴다.
#[test]
fn halted_git_work_is_named() {
    let lab = ready("ug-halted", "");
    someone_changes(&lab, &["a/x.txt"]);
    git(&lab, &["fetch", "-q", "origin", "main:refs/remotes/origin/main"]);
    let run = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(lab.slot()).args(["-c", "user.name=u", "-c", "user.email=u@example.invalid"]).args(args).env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap();
    assert!(!run(&["rebase", "origin/main"]).status.success());
    let told = close(&lab).exits(1);
    assert!(told.contains("a/x.txt") && told.contains(&format!("pm worktree rebase {SLOT} --abort")), "{told}");
    lab.shell(PM_SESSION, &format!("pm worktree rebase {SLOT} --abort")).ok();
    assert_eq!(git(&lab, &["branch", "--show-current"]), BRANCH);

    assert!(!run(&["cherry-pick", "origin/main"]).status.success());
    let told = close(&lab).exits(1);
    assert!(told.contains("CHERRY_PICK_HEAD"), "{told}");
    assert!(run(&["rev-parse", "-q", "--verify", "CHERRY_PICK_HEAD"]).status.success(), "사용자의 작업은 그대로다");
}

/// 손으로 만들거나 지운 작업 폴더는 상태에 보이고 정리하는 명령이 붙는다.
#[test]
fn folders_made_or_removed_by_hand_are_shown() {
    let lab = SessionLab::new("ug-folders");
    lab.open_pm();
    let folder = lab.home.join("work/shop_7");
    git(&lab, &["worktree", "add", "-q", "--detach", folder.to_str().unwrap()]);
    let told = lab.shell(PM_SESSION, "pm config status").ok();
    assert!(told.contains("work/shop_7") && told.contains("`pm config worktree remove work/"), "{told}");
    // 거절 글의 줄처럼 확인을 받으면 대여 기록에 없어도 지운다.
    lab.shell(PM_SESSION, "pm config worktree remove work/shop_7 --user-ack work/shop_7").ok();
    assert!(!folder.exists());
    std::fs::remove_dir_all(lab.slot()).unwrap();
    let told = lab.shell(PM_SESSION, "pm config status").ok();
    assert!(told.contains(&format!("[stale] {SLOT}")) && told.contains("`pm config worktree prune-stale`"), "{told}");
    lab.shell(PM_SESSION, "pm config worktree prune-stale").ok();
    // git 의 등록만 남은 것도 같은 명령들로 끝난다.
    lab.shell(PM_SESSION, &format!("pm config worktree remove {SLOT} --user-ack {SLOT}")).ok();
    let told = lab.shell(PM_SESSION, "pm config status").ok();
    assert!(!told.contains(SLOT), "{told}");
}
