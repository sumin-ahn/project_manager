//! 작업 폴더의 한 줄 명령 — 브랜치까지 받는 대여, 변경을 지닌 전환, 더 꺼내기, 기록의 확인, 행 없는 폴더 지우기, `ask` 칸(AT-014).

use crate::session_support::{write, SessionLab, BRANCH, PM_SESSION, SLOT, TASK};

/// 비어 있는 둘째 작업 폴더까지 있는 홈.
fn two_slots(tag: &str) -> SessionLab {
    let lab = SessionLab::new(tag);
    lab.pm(None, &["config", "worktree", "add", "shop", "--user-ack", "shop"]).ok();
    lab.open_pm();
    lab
}

fn branch(lab: &SessionLab, slot: &str) -> String {
    lab.slots.git(&lab.slots.slot(slot), &["branch", "--show-current"]).trim().to_string()
}

#[test]
fn a_slot_is_borrowed_with_its_branch_or_not_at_all() {
    let lab = two_slots("slot-branch");
    let refused = lab.shell(PM_SESSION, "pm config alloc shop --task main --branch task/new --from nowhere").exits(1);
    assert!(refused.contains("작업 폴더를 빌리지 않았다") && refused.contains("nowhere"), "{refused}");
    lab.shell(PM_SESSION, "pm config alloc shop --task main --branch task/new").exits(2);
    assert!(lab.records().leases.iter().any(|lease| lease.slot == "work/shop_2" && lease.state == "idle"));
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("작업 폴더        `pm config alloc <저장소> --task main --branch <이름> --from <부모>`") || lab.shell(PM_SESSION, "pm").ok().contains("--branch <이름> --from <부모>"), "{shown}");
    let out = lab.shell(PM_SESSION, "pm config alloc shop --task main --branch task/new --from main").ok();
    assert!(out.contains("새 브랜치 `task/new` 를 만들었다"), "{out}");
    assert_eq!(branch(&lab, "work/shop_2"), "task/new");
}

/// 브랜치 없는 새 슬롯에서 먼저 고친 것과, 사용자가 브랜치를 바꾼 슬롯에서 고치던 것은 지닌 채 옮긴다. 겹치면 아무것도 바뀌지 않는다.
#[test]
fn changes_are_carried_only_from_the_two_places() {
    let lab = two_slots("slot-dirty");
    lab.shell(PM_SESSION, "pm config alloc shop --task main").ok();
    let second = lab.slots.slot("work/shop_2");
    write(&second.join("a/x.txt"), "먼저 고침\n");
    lab.shell(PM_SESSION, &format!("pm config task branch {TASK} work/shop_2 task/new --from main")).ok();
    assert_eq!((branch(&lab, "work/shop_2").as_str(), std::fs::read_to_string(second.join("a/x.txt")).unwrap().as_str()), ("task/new", "먼저 고침\n"));
    let refused = lab.shell(PM_SESSION, &format!("pm config task branch {TASK} work/shop_2 task/other --from main")).exits(1);
    assert!(refused.contains("pm session submit") && branch(&lab, "work/shop_2") == "task/new", "{refused}");

    let session = lab.assigned("developer", "T-0001");
    lab.slots.git(&lab.slot(), &["checkout", "-q", "-b", "user/own"]);
    write(&lab.slot().join("b/y.txt"), "사용자의 커밋\n");
    lab.slots.git(&lab.slot(), &["commit", "-q", "-am", "사용자"]);
    lab.edit(&session, &lab.slot().join("b/y.txt"), "겹침\n").ok();
    let refused = lab.shell(PM_SESSION, &format!("pm worktree switch {SLOT} {BRANCH}")).exits(1);
    assert!(refused.contains("b/y.txt") && branch(&lab, SLOT) == "user/own", "{refused}");
    lab.edit(&session, &lab.slot().join("b/y.txt"), "사용자의 커밋\n").ok();
    lab.edit(&session, &lab.slot().join("a/x.txt"), "고치던 것\n").ok();
    lab.shell(PM_SESSION, &format!("pm worktree switch {SLOT} {BRANCH}")).ok();
    assert_eq!((branch(&lab, SLOT).as_str(), std::fs::read_to_string(lab.slot().join("a/x.txt")).unwrap().as_str()), (BRANCH, "고치던 것\n"));
}

/// 기록을 지금 상태로 바꾸려면 세션은 사용자의 확인을 적는다.
#[test]
fn a_session_records_a_slot_only_with_the_users_word() {
    let lab = SessionLab::new("slot-record");
    lab.open_pm();
    lab.slots.git(&lab.slot(), &["checkout", "-q", "-b", "user/own"]);
    let before = lab.slots.leases();
    let refused = lab.shell(PM_SESSION, &format!("pm worktree record {SLOT}")).exits(1);
    assert!(refused.contains(&format!("기록은 `{BRANCH}` 이고 지금은 `user/own` 다")) && refused.contains(&format!("--user-ack {SLOT}")), "{refused}");
    assert_eq!(lab.slots.leases(), before);
    lab.shell(PM_SESSION, &format!("pm worktree record {SLOT} --user-ack {SLOT}")).ok();
    assert!(lab.slots.leases().contains("user/own"));
}

/// 대여 행을 잃은 작업 폴더도 같은 확인으로 지운다. 변경이 있으면 지우지 않는다.
#[test]
fn a_folder_without_a_row_is_removed_with_the_same_checks() {
    let lab = SessionLab::new("slot-orphan");
    let folder = lab.slots.slot("work/shop_7");
    lab.slots.git(&lab.slot(), &["worktree", "add", "-q", "--detach", folder.to_str().unwrap(), "main"]);
    let shown = lab.pm(None, &["config", "status"]).ok();
    assert!(shown.contains("pm config worktree remove work/<저장소>_<N> --user-ack"), "{shown}");
    lab.pm(None, &["config", "worktree", "remove", "work/shop_7"]).exits(1);
    write(&folder.join("a/x.txt"), "남은 변경\n");
    assert!(lab.pm(None, &["config", "worktree", "remove", "work/shop_7", "--user-ack", "work/shop_7"]).exits(1).contains("커밋 안 한 변경"));
    lab.slots.git(&folder, &["checkout", "-q", "--", "a/x.txt"]);
    lab.pm(None, &["config", "worktree", "remove", "work/shop_7", "--user-ack", "work/shop_7"]).ok();
    assert!(!folder.exists());
}

/// 폴더를 제한하지 않은 슬롯에는 더 꺼낼 것이 없다. 제한한 슬롯이면 이름을 확인하고 꺼낸다.
#[test]
fn more_folders_are_taken_out() {
    let lab = SessionLab::new("slot-folders");
    // 폴더 제한은 git 2.36 부터다.
    let version = lab.slots.git(&lab.slot(), &["version"]);
    let mut numbers = version.split_whitespace().nth(2).unwrap().split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    if (numbers.next(), numbers.next()) < (Some(2), Some(36)) {
        return;
    }
    assert!(lab.pm(None, &["worktree", "sync", "--repo", "shop", "--slot", "1", "--add-folders", "a"]).ok().contains("모든 폴더가 있다"));
    lab.slots.git(&lab.slot(), &["sparse-checkout", "set", "--cone", "a"]);
    assert!(!lab.slot().join("b").exists());
    let refused = lab.pm(None, &["worktree", "sync", "--repo", "shop", "--slot", "1", "--add-folders", "nope"]).exits(1);
    assert!(refused.contains("'nope'"), "{refused}");
    lab.pm(None, &["worktree", "sync", "--repo", "shop", "--slot", "1", "--add-folders", "b"]).ok();
    assert!(lab.slot().join("b/y.txt").exists() && lab.slot().join("a/x.txt").exists());
}

/// 확인할 명령. 빈 칸이면 할 일에 나오고, `none` 이면 없다고 정한 것이라 나오지 않는다.
#[test]
fn asked_commands_are_written_once() {
    let lab = SessionLab::new("slot-ask");
    lab.open_pm();
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("확인할 명령 적기 shop: `pm config verify shop --ask '<명령>'`"), "{shown}");
    let refused = lab.shell(PM_SESSION, "pm config verify shop --ask 'gh release delete; file:../x'").exits(1);
    assert!(refused.contains("`file:../x`"), "{refused}");
    lab.shell(PM_SESSION, "pm config verify shop --ask 'gh release delete; file:deploy'").ok();
    assert!(lab.shell(PM_SESSION, "pm config verify shop").ok().contains("확인할 명령: gh release delete; file:deploy"));
    lab.shell(PM_SESSION, "pm config verify shop --ask none").ok();
    assert!(!lab.shell(PM_SESSION, "pm session").ok().contains("확인할 명령 적기"));
}
