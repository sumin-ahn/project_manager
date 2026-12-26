//! 작업 폴더의 반납(T-1200, AT-016) — 끝나지 않은 리뷰가 있는 폴더는 누가 어떻게 불러도 돌려주거나 지우지 못하고, 등록된 세션은 자기 task 의 쉬는 폴더만
//! 돌려준다. 그 밖의 반납은 그대로 된다.

use crate::session_review::finish_as_shown;
use crate::session_reviewer::{Two, OTHER, OTHER_CLUSTER, OTHER_PM};
use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, SLOT, TASK};
use pm_infra::fs::{exclusive_file_lock, DEFAULT_LOCK_MODE};
use pm_infra::pool_store::{edit_records, Records};

const RELEASE: &[&str] = &["config", "release", SLOT];
const FORCE: &[&str] = &["config", "release", SLOT, "--force"];
const REMOVE: &[&str] = &["config", "worktree", "remove", SLOT, "--user-ack", SLOT, "--force"];

fn state(lab: &SessionLab) -> String {
    lab.records().lease(SLOT).unwrap().state.clone()
}

/// 이 명령이 거절되고 대여 기록과 폴더가 그대로인지 본다. 거절된 글이다.
fn kept(lab: &SessionLab, by: Option<&str>, args: &[&str]) -> String {
    let before = (lab.slots.leases(), lab.slot().join("a/x.txt").exists());
    let refused = lab.pm(by, args).exits(1);
    assert_eq!((lab.slots.leases(), lab.slot().join("a/x.txt").exists()), before, "{args:?} {refused}");
    refused
}

fn change(lab: &SessionLab, change: impl FnOnce(&mut Records)) {
    edit_records(&lab.engine_home(), |records| {
        change(records);
        Ok(())
    })
    .unwrap();
}

/// 리뷰하는 동안 누가 그 폴더를 돌려주고 다른 task 가 빌리려 해도, 결과는 맡긴 PM 에게만 간다.
#[test]
fn the_result_goes_to_the_pm_that_assigned_it() {
    let ways: [(&str, Option<&str>, &[&str]); 3] = [("return-goes-other", Some(OTHER_PM), RELEASE), ("return-goes-force", Some(OTHER_PM), FORCE), ("return-goes-terminal", None, RELEASE)];
    let wrong: Vec<(&str, usize, usize)> = ways
        .into_iter()
        .map(|(tag, by, args)| {
            let two = Two::new(tag);
            two.assign(PM_SESSION, CLUSTER, "쿠폰을 본다");
            let reviewer = two.join();
            let results = |task: &str| two.to_pm(task).iter().filter(|mail| mail.text.starts_with("리뷰 제출. ")).count();
            two.lab.pm(by, args);
            two.lab.pm(None, &["config", "alloc", "shop", "--task", OTHER]);
            two.lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
            two.lab.submit_review(&reviewer);
            (tag, results(TASK), results(OTHER))
        })
        .filter(|(_, own, other)| (*own, *other) != (1, 0))
        .collect();
    assert_eq!(wrong, []);
}

/// 열린 리뷰든 전체 시험을 기다리는 리뷰든, 다른 PM, 그 PM 자신, `--force`, 사용자의 터미널, 폴더 지우기가 모두 거절되고 거두는 명령을 보인다. 그 명령으로 거두면
/// 돌려줄 수 있고, 거둔 글은 맡긴 PM 에게 간다. 그 폴더를 빌린 다른 PM 은 아무것도 받지 않는다.
#[test]
fn a_folder_with_a_review_is_kept_by_every_caller() {
    for waits in [false, true] {
        let two = Two::new(if waits { "return-waiting" } else { "return-open" });
        let lab = &two.lab;
        if waits {
            // 이 내용의 전체 시험 기록이 없어 리뷰가 기다린다.
            lab.pm(None, &["config", "verify", "shop", "command: git --exec-path"]).ok();
        }
        two.assign(PM_SESSION, CLUSTER, "쿠폰을 본다");
        assert_eq!(!lab.records().lease(SLOT).unwrap().waiting.is_empty(), waits);
        let command = format!("pm session end code-reviewer --task {TASK} --force");
        let review = format!("멈춤: {SLOT} 에 task {TASK} 이 맡긴 리뷰가 끝나지 않았다: {CLUSTER} (code-reviewer). 기다리거나 먼저 거둔다: `{command}`");
        for (by, args) in [(None, RELEASE), (None, FORCE), (None, REMOVE), (None, &["config", "release", SLOT, "--task", TASK]), (Some(PM_SESSION), RELEASE), (Some(PM_SESSION), FORCE), (Some(PM_SESSION), REMOVE), (Some(OTHER_PM), REMOVE)] {
            let refused = kept(lab, by, args);
            assert!(refused.contains(&review), "{by:?} {args:?} {refused}");
        }
        for args in [RELEASE, FORCE] {
            assert!(kept(lab, Some(OTHER_PM), args).contains(&format!("{SLOT} 은 task {TASK} 이 빌린 폴더다")));
        }
        let before = two.to_pm(TASK).len();
        lab.pm(waits.then_some(PM_SESSION), &command.split(' ').skip(1).collect::<Vec<_>>()).ok();
        assert_eq!(two.to_pm(TASK).len() > before, !waits, "사용자가 거두면 맡긴 PM 이 안다. 자기가 거둔 것은 알리지 않는다");
        lab.pm(None, RELEASE).ok();
        assert_eq!(state(lab), "idle");
        let others = two.to_pm(OTHER).len();
        lab.pm(None, &["config", "alloc", "shop", "--task", OTHER]).ok();
        assert_eq!((lab.records().lease(SLOT).unwrap().session.as_str(), two.to_pm(OTHER).len()), (OTHER, others));
    }

    // 두 Reviewer 의 리뷰는 저마다 거둔다.
    let two = Two::new("return-pair");
    let lab = &two.lab;
    for name in ["code-reviewer", "code-reviewer#2"] {
        lab.shell(PM_SESSION, &format!("pm session assign {name} {CLUSTER} '본다'")).ok();
    }
    let refused = kept(lab, None, FORCE);
    assert!(refused.contains(&format!("{CLUSTER} (code-reviewer), {CLUSTER} (code-reviewer#2)")) && refused.contains("`pm session end code-reviewer#2 --task main --force`"), "{refused}");
    lab.pm(None, &["session", "end", "code-reviewer", "--task", TASK, "--force"]).ok();
    assert!(!kept(lab, None, FORCE).contains("(code-reviewer)"));
    lab.pm(None, &["session", "end", "code-reviewer#2", "--task", TASK, "--force"]).ok();
    // 다른 task 의 폴더에 열린 리뷰는 이 폴더와 상관없다.
    two.assign(OTHER_PM, OTHER_CLUSTER, "환율을 본다");
    lab.pm(Some(PM_SESSION), RELEASE).ok();
}

/// 등록된 세션은 `--force` 로도 남의 폴더와 쓰는 중인 폴더를 돌려주지 못한다. 자기 task 의 쉬는 폴더는 돌려준다. 자기가 표시한 파일은 막지 않는다.
#[test]
fn a_session_returns_only_its_own_idle_folder() {
    let two = Two::new("return-session");
    let lab = &two.lab;
    assert!(kept(lab, Some(OTHER_PM), &["config", "release", SLOT, "--task", OTHER]).contains("소유가 아니다"));
    for args in [RELEASE, FORCE, &["config", "release", SLOT, "--task", TASK]] {
        let refused = kept(lab, Some(OTHER_PM), args);
        assert!(refused.contains(&format!("멈춤: {SLOT} 은 task {TASK} 이 빌린 폴더다. 이 세션은 task {OTHER} 의 pm 이다. 그 task 의 PM 이 돌려주거나, 사용자가 터미널에서 `pm config release {SLOT}` 을 부른다")), "{refused}");
    }
    let busy = |hint: &str| {
        for args in [RELEASE, FORCE] {
            let refused = kept(lab, Some(PM_SESSION), args);
            assert!(refused.contains(&format!("멈춤: {SLOT} 을 쓰는 중이다. ")) && refused.contains(hint), "{refused}");
        }
    };
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '더'").ok();
    let developer = lab.row("developer");
    busy("developer 가 맡은 T-0001 의 일이 열려 있다. 끝나기를 기다리거나 먼저 거둔다: `pm session end developer --force`");
    assert!(lab.pm(Some(&developer.session), RELEASE).exits(1).contains("PM 의 일이다"));
    lab.shell(PM_SESSION, "pm session end developer --force").ok();

    let id = lab.records().named(OTHER, "pm").unwrap().id;
    change(lab, |records| records.leases.iter_mut().find(|lease| lease.slot == SLOT).unwrap().editing.push(("a/x.txt".into(), id)));
    busy("고치는 중인 파일이 있다 (a/x.txt)");
    let own = lab.records().named(TASK, "pm").unwrap().id;
    change(lab, |records| records.leases.iter_mut().find(|lease| lease.slot == SLOT).unwrap().editing[0].1 = own);
    exclusive_file_lock(&pm_infra::paths::slot_lock_file(&lab.engine_home(), SLOT), DEFAULT_LOCK_MODE, || {
        busy("제출이나 시험, 종결이 쓰는 중이다");
        Ok::<_, pm_core::exit::PmError>(())
    })
    .unwrap();

    write(&lab.slot().join("stray.txt"), "남은 것\n");
    assert!(kept(lab, Some(PM_SESSION), FORCE).contains("커밋 안 한 변경이 있다"));
    std::fs::remove_file(lab.slot().join("stray.txt")).unwrap();
    let out = lab.pm(Some(PM_SESSION), RELEASE).ok();
    assert!(out.contains("반납") && state(lab) == "idle", "{out}");
}

/// 리뷰가 끝나지 않은 것이 아니면 터미널의 반납은 전과 같다. 끝난 리뷰만 있는 폴더, 종결한 묶음의 폴더, 폴더가 없어진 대여 줄의 정리도 된다.
/// task 끝내기는 `session_reviewer.rs` 가 본다.
#[test]
fn a_terminal_returns_what_holds_no_review() {
    // 구현이 열려 있어도 사용자는 돌려준다. 결과는 그 세션의 task 로 간다.
    let two = Two::new("return-terminal");
    let lab = &two.lab;
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '더'").ok();
    assert!(lab.pm(None, &["config", "release", SLOT, "--task", OTHER]).exits(1).contains("소유가 아니다"));
    lab.pm(None, RELEASE).ok();
    assert_eq!(state(lab), "idle");

    // 끝난 리뷰만 있는 폴더를 다른 task 의 리뷰를 보는 중인 Reviewer 가 막지 않는다.
    let two = Two::new("return-finished");
    let lab = &two.lab;
    let (reviewer, _) = two.both();
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &[], &[]);
    lab.submit_review(&reviewer);
    assert_eq!(lab.row("code-reviewer").work.len(), 1);
    finish_as_shown(lab, &["T-0001"]);
    lab.pm(Some(PM_SESSION), RELEASE).ok();
    assert_eq!(state(lab), "idle");

    // 폴더를 손으로 지운 대여 줄. 리뷰가 열려 있어도 정리한다.
    let two = Two::new("return-stale");
    let lab = &two.lab;
    two.assign(PM_SESSION, CLUSTER, "쿠폰을 본다");
    std::fs::remove_dir_all(lab.slot()).unwrap();
    assert!(lab.pm(None, RELEASE).exits(1).contains("맡긴 리뷰가 끝나지 않았다"));
    let out = lab.pm(None, &["config", "worktree", "prune-stale"]).ok();
    assert!(out.contains(SLOT) && lab.records().lease(SLOT).is_none(), "{out}");
}

/// 맡기는 도중에 폴더가 반납되면 일도 기다리는 리뷰도 적지 않는다. 적으면 그 폴더를 다음에 빌린 task 의 것이 된다.
#[test]
fn an_assignment_does_not_land_on_a_returned_folder() {
    let two = Two::new("return-race");
    let lab = &two.lab;
    let home = lab.engine_home();
    let assigning = exclusive_file_lock(&pm_infra::paths::record_lock_file(&home, true), DEFAULT_LOCK_MODE, || {
        let assigning = lab.spawn_pm(PM_SESSION, &["session", "assign", "code-reviewer", CLUSTER, "쿠폰을 본다"]);
        // 확인을 마치고 board 의 차례를 기다린다. 시험 사본은 그 바로 앞에 만든다.
        lab.until("맡기기의 확인", || pm_infra::test_copy::copy_path(&home, SLOT).join("a/x.txt").exists() && !pm_infra::fs::lock_is_held(&pm_infra::paths::slot_lock_file(&home, SLOT)).unwrap());
        lab.pm(None, RELEASE).ok();
        Ok::<_, pm_core::exit::PmError>(assigning)
    })
    .unwrap();
    let ended = assigning.wait_with_output().unwrap();
    let told = String::from_utf8_lossy(&ended.stderr).into_owned();
    assert!(ended.status.code() == Some(1) && told.contains(&format!("그 사이에 {SLOT} 을 반납했다")), "{told}");
    assert!(lab.records().sessions.iter().all(|row| row.name != "code-reviewer"), "세션도 띄우지 않는다");
}
