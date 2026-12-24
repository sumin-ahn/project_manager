//! 한 슬롯을 함께 쓰는 세션들의 파일과 커밋(AT-010).

use crate::session_support::{write, SessionLab, PASSING_VERIFY, PM_SESSION, SLOT};
use pm_infra::pool_store::edit_records;

/// 개발 세션 둘(`developer` 는 T-0001, `developer-order` 는 T-0002)이 한 슬롯에서 일하는 홈.
fn pair(tag: &str) -> (SessionLab, String, String) {
    let lab = SessionLab::new(tag);
    lab.module("order", &["b/**"], &[], PASSING_VERIFY);
    lab.open_pm();
    let first = lab.assigned("developer", "T-0001");
    let second = lab.assigned("developer-order", "T-0002");
    lab.fill_round(&first, "T-0001/01-developer.md", "첫째 일");
    lab.fill_round(&second, "T-0002/01-developer.md", "둘째 일");
    (lab, first, second)
}

/// 두 세션이 차례로 내면 커밋마다 자기 파일만 든다. 지운 파일도 커밋된다.
#[test]
fn two_sessions_commit_only_their_own_files() {
    let (lab, first, second) = pair("files-pair");
    let slot = lab.slot();
    write(&slot.join("old.txt"), "옛것\n");
    lab.slots.git(&slot, &["add", "old.txt"]);
    lab.slots.git(&slot, &["commit", "-q", "-m", "seed"]);
    lab.edit(&first, &slot.join("a/x.txt"), "첫째\n").ok();
    lab.edit(&second, &slot.join("b/y.txt"), "둘째\n").ok();
    let refused = lab.edit(&second, &slot.join("a/x.txt"), "덮음\n").denial();
    assert!(refused.contains("a/x.txt 는 developer 가 고치는 중이다 (T-0001)"), "{refused}");
    assert_eq!(std::fs::read_to_string(slot.join("a/x.txt")).unwrap(), "첫째\n");
    let refused = lab.shell(&second, &format!("pm session remove {}", slot.join("a/x.txt").display())).exits(1);
    assert!(refused.contains("developer 가 고치는 중이다"), "{refused}");
    let removed = lab.shell(&first, &format!("pm session remove {}", slot.join("old.txt").display())).ok();
    assert_eq!(removed.split("지금 할 수 있는 일").next().unwrap().lines().count(), 1, "{removed}");

    lab.shell(&first, "pm session submit '첫째 칸'").ok();
    assert_eq!(lab.files_of("HEAD"), ["a/x.txt", "old.txt"]);
    assert_eq!(lab.editing(), [("b/y.txt".to_string(), lab.row("developer-order").id)]);
    lab.shell(&second, "pm session submit").ok();
    assert_eq!(lab.files_of("HEAD"), ["b/y.txt"]);
    assert_eq!(lab.slot_commits(), ["T-0002 쿠폰 칸 T-0002", "T-0001 첫째 칸", "seed"]);
    assert!(lab.editing().is_empty());
}

/// 표시 없는 변경은 함께 일하는 세션이 있을 때만 묻고, `--add` 와 `--leave` 로 풀린다.
#[test]
fn unmarked_changes_are_asked_only_when_working_together() {
    let (lab, first, second) = pair("files-unmarked");
    let slot = lab.slot();
    lab.edit(&first, &slot.join("a/x.txt"), "첫째\n").ok();
    lab.edit(&second, &slot.join("b/y.txt"), "둘째\n").ok();
    write(&slot.join("generated file.txt"), "명령이 만든 것\n");
    let text = lab.shell(&first, "pm session submit").exits(1);
    assert!(text.contains("아무도 표시하지 않은 변경이 있다.\n  generated file.txt\n"), "{text}");
    assert!(text.contains("`pm session submit T-0001 --add 'generated file.txt'`") && text.contains("--leave 'generated file.txt'"), "{text}");
    assert!(text.contains("함께 일하는 세션: developer-order"), "{text}");
    assert_eq!((lab.slot_commits().len(), lab.row("developer").work.len()), (0, 1));
    let text = lab.shell(&first, "pm session submit T-0001 --add b/y.txt --add none.txt").exits(1);
    assert!(text.contains("--add b/y.txt: 다른 세션이 고치는 중인 파일이다") && text.contains("--add none.txt: 변경이 없는"), "{text}");
    lab.shell(&first, "pm session submit T-0001 --leave 'generated file.txt'").ok();
    assert_eq!(lab.files_of("HEAD"), ["a/x.txt"]);
    // 혼자 남으면 묻지 않는다.
    lab.shell(&second, "pm session submit").ok();
    assert_eq!(lab.files_of("HEAD"), ["b/y.txt", "generated file.txt"]);
}

/// 시험이 실패하면 커밋도 제출도 없다. 검증 명령 안의 `pm` 은 역할 세션의 것으로 막히지 않는다.
#[test]
fn a_failed_test_commits_nothing() {
    let (lab, first, second) = pair("files-tests");
    let slot = lab.slot();
    lab.edit(&first, &slot.join("a/x.txt"), "[a]\n").ok();
    lab.edit(&second, &slot.join("b/y.txt"), "둘째\n").ok();
    let verify = |command: &str| lab.shell(PM_SESSION, &format!("pm config verify shop 'command: {command}'")).ok();
    verify("git no-such-command");
    let text = lab.shell(&first, "pm session submit").exits(1);
    assert!(text.contains("시험이 실패해 커밋하지 않았다.\n시험: 전체 실패 (종료 1). 출력 .project_manager/.local/sessions/"), "{text}");
    assert!(text.contains("  다른 세션이 고치는 파일: b/y.txt (developer-order)"), "{text}");
    assert!(lab.slot_commits().is_empty() && lab.editing().len() == 2 && lab.row("developer").work.len() == 1);
    assert!(!std::fs::read_to_string(lab.round("T-0001/01-developer.md")).unwrap().contains("<!-- pm "));
    verify("pm config status");
    lab.shell(&first, "pm session submit").ok();
    assert_eq!(lab.slot_commits().len(), 1);
    // 남의 변경이 없으면 슬롯에서 돈다. 시험하는 동안 파일이 바뀌면 시험하지 않은 내용이라 커밋하지 않는다.
    lab.shell(&second, "pm session submit").ok();
    lab.ticket("T-0003", "normal", "n/a");
    lab.cluster(&["T-0001", "T-0002", "T-0003"]);
    lab.commit_board("셋째");
    lab.shell(PM_SESSION, "pm session assign developer T-0003 '글'").ok();
    lab.edit(&first, &slot.join("a/x.txt"), "[b]\n").ok();
    lab.fill_round(&first, "T-0003/01-developer.md", "한 일");
    verify("git config -f a/x.txt core.bare true");
    let text = lab.shell(&first, "pm session submit").exits(1);
    assert!(text.contains("시험하는 동안 파일이 바뀌었다. 커밋하지 않았다.") && text.contains("\n  a/x.txt"), "{text}");
    assert_eq!((lab.slot_commits().len(), lab.row("developer").work.len()), (2, 1));
    lab.shell(PM_SESSION, "pm config verify shop none").ok();
    let out = lab.shell(&first, "pm session submit").ok();
    assert!(out.starts_with("시험: 없음 (검증 방법이 none)\n커밋: "), "{out}");
}

/// 커밋만 한 뒤의 제출은 그 커밋과 시험을 그대로 적고 새로 시험하지 않는다.
#[test]
fn commit_only_is_carried_into_the_submission() {
    let lab = SessionLab::new("files-only");
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "하나\n").ok();
    let out = lab.shell(&session, "pm session submit --commit-only '첫 커밋'").ok();
    assert!(out.contains("커밋: ") && !out.contains("제출:"), "{out}");
    assert_eq!(lab.row("developer").work[0].commits.len(), 1);
    lab.fill_round(&session, "T-0001/01-developer.md", "다 했다");
    let out = lab.shell(&session, "pm session submit").ok();
    assert!(out.starts_with("커밋: 없음 (바뀐 파일 없음)\n제출: T-0001 → pm"), "{out}");
    let record = pm_core::session_rules::submit_records(&std::fs::read_to_string(lab.round("T-0001/01-developer.md")).unwrap()).remove(0);
    assert_eq!((record.commits.len(), record.tests.len()), (1, 1));
}

/// 맡은 일이 없으면 고치지 못하고, PM 에게 넘기는 글을 준다. 빈 양식은 내지 못한다.
#[test]
fn work_is_needed_to_edit_and_a_filled_round_to_submit() {
    let lab = SessionLab::new("files-idle");
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "하나\n").ok();
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("T-0001: ") && text.contains("01-developer.md"), "{text}");
    assert!(lab.slot_commits().is_empty());
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    let refused = lab.edit(&session, &lab.slot().join("a/x.txt"), "더\n").denial();
    assert!(refused.contains(&format!("{SLOT} 에 맡은 일이 없어")) && refused.contains("사용자 요청: <시킨 내용>"), "{refused}");
    assert!(lab.edit(&session, &lab.round("T-0001/01-developer.md"), "바꿈").denial().contains("이미 낸 것이다"));
    assert!(lab.shell(&session, "pm session submit").exits(1).contains("맡은 일이 없다"));
}

/// 역할 세션의 PM 명령은 훅 없이도 막힌다.
#[test]
fn pm_commands_are_refused_without_the_hook() {
    let lab = SessionLab::new("files-entry");
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    for args in [&["update"][..], &["finish", "--cluster", "C-coupon", "--task", "main"], &["session", "assign", "developer", "T-0002", "글"]] {
        let text = lab.pm(Some(&session), args).exits(1);
        assert!(text.contains("이 명령은 PM 의 일이다 (developer 세션에서 부를 수 없다)"), "{args:?}\n{text}");
    }
    lab.pm(Some(&session), &["board", "list"]).ok();
}

/// 앞 세션이 고치고 되돌리지 않은 채 일을 뺏겨도, 그 변경은 남의 표시로 남아 섞이지 않는다.
#[test]
fn another_sessions_change_is_never_swept_in() {
    let (lab, first, second) = pair("files-others");
    lab.edit(&second, &lab.slot().join("b/y.txt"), "둘째\n").ok();
    edit_records(&lab.engine_home(), |records| {
        records.named_mut("main", "developer-order").unwrap().work.clear();
        Ok(())
    })
    .unwrap();
    lab.edit(&first, &lab.slot().join("a/x.txt"), "첫째\n").ok();
    lab.shell(&first, "pm session submit").ok();
    assert_eq!(lab.files_of("HEAD"), ["a/x.txt"]);
    assert_eq!(lab.slots.git(&lab.slot(), &["status", "--porcelain", "--untracked-files=all"]), " M b/y.txt\n");
}

/// 슬롯의 대여 기록이 없으면 어느 저장소의 시험인지 모르므로 전체 시험으로 이어 가지 않고 멈춘다.
#[test]
fn a_slot_without_its_record_stops_the_submit() {
    let lab = SessionLab::new("files-no-lease");
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "하나\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    edit_records(&lab.engine_home(), |records| {
        records.leases.clear();
        Ok(())
    })
    .unwrap();
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains(&format!("{SLOT} 이 대여 기록에 없다")), "{text}");
    assert!(lab.slot_commits().is_empty());
}
