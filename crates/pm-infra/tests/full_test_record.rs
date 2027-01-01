//! 전체 시험의 대상, 기록, 판정. 실제 git, 두 프로세스, 묶음 기록(AT-002).

use crate::session_rig::{write, SessionRig};
use pm_core::exit::PmError;
use pm_core::regression_rules::{TestRow, Verdict, KEPT_ROWS};
use pm_infra::paths::test_records_file;
use pm_infra::regression::{full_tests, judged, record_submit_tests, subject, tree_subject, uncommitted, NoSubject, Ran, Shown, Subject};
use pm_infra::regression_store::{add_row, read_rows};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const AREAS_HEAD: &str = "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n";
const HOLDER_FOLDER: &str = "FULL_TEST_RECORD_HOME";
/// 두 프로세스가 저마다 덧붙이는 줄 수.
const EACH: usize = 40;

/// 저장소 `code` 의 검증 명령을 정한다.
fn verify(rig: &SessionRig, command: &str) {
    write(&rig.home.root.join(".project_manager/areas.md"), &format!("{AREAS_HEAD}| code |  |  | command: {command} |  |  |  |  |\n"));
}

fn made(rig: &SessionRig, folder: &Path) -> Subject {
    rig.with_ctx(|ctx| subject(ctx, folder, "HEAD").unwrap().unwrap())
}

fn dirty(rig: &SessionRig, subject: &Subject) -> Vec<String> {
    rig.with_ctx(|ctx| uncommitted(ctx, subject).unwrap())
}

fn run_tests(rig: &SessionRig, subject: &Subject, reason: Option<&str>) -> Ran {
    let log = rig.root.join("log/tests.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    rig.with_ctx(|ctx| full_tests(ctx, subject, &uncommitted(ctx, subject).unwrap(), reason, Shown::Log(&log), &|| false).unwrap())
}

fn rows(rig: &SessionRig) -> Vec<TestRow> {
    read_rows(&rig.home).unwrap()
}

fn commit(rig: &SessionRig, folder: &Path, message: &str) {
    rig.git(folder, &["add", "-A"]);
    rig.git(folder, &["commit", "-q", "--allow-empty", "-m", message]);
}

fn row(at: &str, passed: bool) -> TestRow {
    TestRow {
        tree: "t".into(),
        head: String::new(),
        command: "c".into(),
        passed,
        rc: i64::from(!passed),
        seconds: 1,
        place: "work/code_1".into(),
        after_failure: None,
        at: at.into(),
        approved: None,
    }
}

/// 열쇠는 커밋한 내용의 트리다. 커밋이 달라도 내용이 같으면 돌지 않는다.
#[test]
fn the_key_is_the_committed_content() {
    let rig = SessionRig::new("ft-key");
    let first = made(&rig, &rig.slot());
    assert_eq!(first.key, rig.git(&rig.slot(), &["rev-parse", "HEAD^{tree}"]).trim());
    assert_eq!((first.place.as_str(), first.command.as_deref(), dirty(&rig, &first).len()), ("work/code_1", Some("git --version"), 0));
    // 커밋하기 전의 트리로 만든 것도 열쇠가 같다.
    let mut uncommitted_tree = rig.with_ctx(|ctx| tree_subject(ctx, &rig.slot(), &first.key).unwrap().unwrap());
    assert_eq!(std::mem::replace(&mut uncommitted_tree.head, first.head.clone()), "");
    assert_eq!(uncommitted_tree, first);
    let Ran::Judged(Verdict::Passed(kept)) = run_tests(&rig, &first, None) else { panic!() };
    commit(&rig, &rig.slot(), "빈 커밋");
    let second = made(&rig, &rig.slot());
    assert!(second.head != first.head && second.key == first.key);
    assert_eq!(run_tests(&rig, &second, None), Ran::Kept(Verdict::Passed(kept)));
    write(&rig.slot().join("a.txt"), "바뀜\n");
    commit(&rig, &rig.slot(), "내용");
    let third = made(&rig, &rig.slot());
    assert!(third.key != first.key && matches!(run_tests(&rig, &third, None), Ran::Judged(Verdict::Passed(_))));
    assert_eq!(rows(&rig).len(), 2);
}

/// 코드와 기록이 한 저장소인 홈은 기록 폴더를 빼고 본다. 기록의 변경과 커밋은 시험할 내용을 바꾸지 않는다.
#[test]
fn a_home_with_its_own_code_ignores_the_records() {
    let rig = SessionRig::new("ft-home");
    let root = rig.home.root.clone();
    write(&root.join(".gitignore"), "work/\n.project_manager/.local/\n");
    write(&root.join("src/a.txt"), "a\n");
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-q", "-m", "home"]] {
        rig.git(&root, args);
    }
    write(&root.join(".project_manager/areas.md"), &format!("{AREAS_HEAD}| own |  | {} | command: git --version |  |  |  |  |\n", root.display()));
    let first = made(&rig, &root);
    assert_eq!((first.place.as_str(), first.key.len(), dirty(&rig, &first).len()), (".", 64, 0), "{first:?}");
    commit(&rig, &root, "기록만");
    assert_eq!(made(&rig, &root).key, first.key);
    let tree = rig.git(&root, &["rev-parse", "HEAD^{tree}"]).trim().to_string();
    assert_eq!(rig.with_ctx(|ctx| tree_subject(ctx, &root, &tree).unwrap().unwrap()).key, first.key);
    write(&root.join(".project_manager/note.md"), "기록\n");
    write(&root.join("src/a.txt"), "b\n");
    assert_eq!(dirty(&rig, &made(&rig, &root)), ["src/a.txt"]);
    commit(&rig, &root, "코드");
    assert_ne!(made(&rig, &root).key, first.key);
}

/// 커밋하지 않은 변경, 도는 동안의 커밋과 추적하는 파일의 변경은 줄을 남기지 않는다. 시험이 남긴 새 파일은 바뀜이 아니다.
#[test]
fn an_unclean_run_leaves_no_row() {
    let rig = SessionRig::new("ft-unclean");
    let slot = rig.slot();
    write(&slot.join("draft.txt"), "x");
    let unclean = made(&rig, &slot);
    assert_eq!((dirty(&rig, &unclean), run_tests(&rig, &unclean, None)), (vec!["draft.txt".to_string()], Ran::Unrecorded(0)));
    std::fs::remove_file(slot.join("draft.txt")).unwrap();
    verify(&rig, "git mv a.txt moved.txt");
    let Ran::Changed(changed) = run_tests(&rig, &made(&rig, &slot), None) else { panic!() };
    assert!(changed.contains(&"moved.txt".to_string()), "{changed:?}");
    rig.git(&slot, &["mv", "moved.txt", "a.txt"]);
    verify(&rig, "git rm -q b.txt && git commit -q -m during");
    assert_eq!(run_tests(&rig, &made(&rig, &slot), None), Ran::Changed(vec!["b.txt".into()]));
    assert!(rows(&rig).is_empty());
    verify(&rig, "git version > left.txt");
    assert!(matches!(run_tests(&rig, &made(&rig, &slot), None), Ran::Judged(Verdict::Passed(_))));
    assert_eq!(rows(&rig).len(), 1);
}

/// 부르는 쪽이 끊으면 줄이 없다.
#[test]
fn a_stopped_run_leaves_no_row() {
    let rig = SessionRig::new("ft-stopped");
    let log = rig.root.join("tests.log");
    let ran = rig.with_ctx(|ctx| full_tests(ctx, &made(&rig, &rig.slot()), &[], None, Shown::Log(&log), &|| true).unwrap());
    assert_eq!(ran, Ran::Stopped);
    assert!(rows(&rig).is_empty());
}

/// 없는 커밋, 커밋이 아닌 것, 첫 커밋 앞은 까닭마다의 실패 글로 멈춘다.
#[test]
fn unreadable_commits_say_which_read_failed() {
    let rig = SessionRig::new("ft-nowhere");
    let slot = rig.slot();
    let failed = |commit: &str| {
        let error = rig.with_ctx(|ctx| subject(ctx, &slot, commit).unwrap_err());
        let PmError::Engine(error) = error else { panic!("엔진 오류여야 한다") };
        error.lines().join("\n")
    };
    let nowhere = "1".repeat(40);
    let text = failed(&nowhere);
    assert!(text.contains(&format!("'cat-file', '-t', '{nowhere}']' returned non-zero exit status 128")), "{text}");
    let blob = rig.git(&slot, &["rev-parse", "HEAD:a.txt"]).trim().to_string();
    let text = failed(&blob);
    assert!(text.contains(&format!("'rev-parse', '--verify', '{blob}^{{commit}}']' returned non-zero exit status 128")), "{text}");
    rig.git(&slot, &["symbolic-ref", "HEAD", "refs/heads/none"]);
    let text = failed("HEAD");
    assert!(text.contains("'cat-file', '-t', 'HEAD']' returned non-zero exit status 128"), "{text}");
}

/// 검증하지 않기로 한 저장소, 정하지 않은 저장소, 빌리지 않은 폴더, 등록한 코드가 없는 홈.
#[test]
fn folders_without_tests_are_told_apart() {
    let rig = SessionRig::new("ft-none");
    let areas = |verify: &str| write(&rig.home.root.join(".project_manager/areas.md"), &format!("{AREAS_HEAD}| code |  |  | {verify} |  |  |  |  |\n"));
    areas("none");
    let none = made(&rig, &rig.slot());
    assert_eq!((none.command.clone(), run_tests(&rig, &none, None)), (None, Ran::Kept(Verdict::NoTests)));
    areas("");
    let refused = |folder: PathBuf| rig.with_ctx(|ctx| subject(ctx, &folder, "HEAD").unwrap().unwrap_err());
    let NoSubject::Refused(text) = refused(rig.slot()) else { panic!() };
    assert!(text.starts_with("저장소 code 의 검증 방법을 정하지 않았다. `pm config verify code"), "{text}");
    assert!(matches!(refused(rig.home.root.join("work")), NoSubject::Refused(_)));
    assert_eq!(refused(rig.home.root.clone()), NoSubject::NotATarget);
}

/// 뒤의 `KEPT_ROWS` 줄만 남고, 있던 줄은 모르는 칸까지 바이트가 그대로다.
#[test]
fn old_rows_fall_off_and_the_rest_keep_their_bytes() {
    let rig = SessionRig::new("ft-kept");
    let path = test_records_file(&rig.home);
    let odd = row("0", true).to_line().replace("{\"tree\"", "{\"later\":  1, \"tree\"");
    let old: String = (1..KEPT_ROWS).map(|n| format!("{}\n", row(&n.to_string(), true).to_line())).collect();
    write(&path, &format!("{old}{odd}\n"));
    add_row(&rig.home, &row("last", false)).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!((lines.len(), lines[KEPT_ROWS - 2]), (KEPT_ROWS, odd.as_str()));
    let rows = rows(&rig);
    assert_eq!((rows[0].at.as_str(), rows[KEPT_ROWS - 1].at.as_str()), ("2", "last"));
}

#[test]
#[ignore = "two_processes_lose_no_row 가 띄우는 도우미"]
fn child_adds_rows() {
    let root = PathBuf::from(std::env::var_os(HOLDER_FOLDER).expect("부모 시험이 넣는다"));
    let home = pm_infra::paths::home_at(&root, None, None).unwrap();
    for n in 0..EACH {
        add_row(&home, &row(&format!("{}-{n}", std::process::id()), true)).unwrap();
    }
}

#[test]
fn two_processes_lose_no_row() {
    let rig = SessionRig::new("ft-two");
    let start = || {
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "full_test_record::child_adds_rows", "--test-threads", "1"])
            .env(HOLDER_FOLDER, &rig.home.root)
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    };
    let children = [start(), start()];
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    let mut at: Vec<String> = rows(&rig).into_iter().map(|row| row.at).collect();
    at.sort();
    at.dedup();
    assert_eq!(at.len(), 2 * EACH);
}

/// 묶음 기록의 줄이 먼저이고 이 PC 에만 있는 줄이 뒤다. 다른 PC 의 실패는 이 PC 의 통과로 풀리지 않는다.
#[test]
fn shared_failures_come_before_the_rows_of_this_pc() {
    let rig = SessionRig::new("ft-shared");
    let slot = made(&rig, &rig.slot());
    let pass = rig.with_ctx(|ctx| record_submit_tests(ctx, &slot, 0, 3).unwrap());
    assert!(matches!(pass, Verdict::Passed(_)));
    let shared = |lines: &[String]| {
        let lines: String = lines.iter().map(|line| format!("- '{line}'\n")).collect();
        write(&rig.home.board_root.join("tickets/clusters/C-x.md"), &format!("---\nid: C-x\ntickets: []\nbase_branch: main\nbranch: task/x\nstatus: open\ntests:\n{lines}---\n"));
    };
    let failed = TestRow { tree: slot.key.clone(), command: "git --version".into(), ..row("2026", false) };
    shared(&[failed.to_line()]);
    let judge = || rig.with_ctx(|ctx| judged(ctx, &subject(ctx, &rig.slot(), "HEAD").unwrap().unwrap()).unwrap());
    assert_eq!(made(&rig, &rig.slot()).cluster.as_deref(), Some("C-x"));
    assert_eq!(judge(), Verdict::Failed(failed.clone()));
    let reasoned = TestRow { after_failure: Some("원격".into()), ..TestRow { passed: true, rc: 0, ..failed.clone() } };
    shared(&[failed.to_line(), reasoned.to_line()]);
    assert!(matches!(judge(), Verdict::Passed(_)));
    shared(&["{깨짐".to_string()]);
    let error = rig.with_ctx(|ctx| judged(ctx, &subject(ctx, &rig.slot(), "HEAD").unwrap().unwrap()).unwrap_err());
    assert!(format!("{error:?}").contains("의 tests 를 읽지 못했다"), "{error:?}");
}
