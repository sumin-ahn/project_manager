//! 커밋할 때의 시험 — 어느 시험을 어느 내용으로 돌리는가(AT-015).

use crate::session_support::{write, SessionLab, PM_SESSION, SLOT};
use pm_core::session_rules::submit_records;
use pm_infra::test_copy::copy_path;

/// 파일 `<이름>/state` 에 `ok` 가 있어야 통과하는 시험. git 으로 해서 두 OS 에서 같다.
fn passes(name: &str) -> String {
    format!("git grep --no-index -q ok -- {name}/state")
}

/// 모듈 셋(`web` 은 `order` 에, `order` 는 `coupon` 에 기댄다)과 추적하는 상태 파일이 있는 홈.
fn three(tag: &str) -> SessionLab {
    let lab = SessionLab::new(tag);
    for (name, needs) in [("coupon", &[][..]), ("order", &["coupon"][..]), ("web", &["order"][..])] {
        lab.module(name, &[&format!("{name}/**")], needs, &passes(name));
        write(&lab.slot().join(name).join("state"), "ok\n");
    }
    lab.slots.git(&lab.slot(), &["add", "-A"]);
    lab.slots.git(&lab.slot(), &["commit", "-q", "-m", "seed"]);
    lab.open_pm();
    lab
}

fn state(lab: &SessionLab, session: &str, module: &str, text: &str) {
    lab.edit(session, &lab.slot().join(module).join("state"), text).ok();
}

fn copy(lab: &SessionLab) -> std::path::PathBuf {
    copy_path(&lab.engine_home(), SLOT)
}

/// 고친 모듈과 그것에 기댄 모듈의 시험만 돈다. 남의 변경이 없으면 슬롯에서 돌고 사본을 만들지 않는다.
#[test]
fn the_tests_of_the_module_and_its_dependents_run() {
    let lab = three("tests-needs");
    let session = lab.assigned("developer-order", "T-0001");
    state(&lab, &session, "order", "ok 하나\n");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let out = lab.shell(&session, "pm session submit").ok();
    assert!(out.starts_with("시험 시작: order, web\n시험: order 통과, web 통과\n커밋: "), "{out}");
    assert!(!copy(&lab).exists());
    let record = submit_records(&std::fs::read_to_string(lab.round("T-0001/01-developer.md")).unwrap()).remove(0);
    assert_eq!(record.tests, [(passes("order"), 0), (passes("web"), 0)]);

    // 기댄 모듈의 시험이 실패하면 커밋도, 라운드도, 편지도, 표시도 그대로다.
    let session = lab.assigned("developer-coupon", "T-0002");
    lab.fill_round(&session, "T-0002/01-developer.md", "한 일");
    write(&lab.slot().join("web/state"), "깨짐\n");
    lab.slots.git(&lab.slot(), &["commit", "-q", "-am", "먼저 커밋된 변경"]);
    state(&lab, &session, "coupon", "ok 둘\n");
    let round = std::fs::read_to_string(lab.round("T-0002/01-developer.md")).unwrap();
    let before = (lab.slot_commits(), lab.mails().len(), lab.editing());
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("시험 시작: coupon, order, web\n") && text.contains("시험이 실패해 커밋하지 않았다.\n시험: web 실패 (종료 1). 출력 "), "{text}");
    assert_eq!((lab.slot_commits(), lab.mails().len(), lab.editing()), before);
    assert_eq!(std::fs::read_to_string(lab.round("T-0002/01-developer.md")).unwrap(), round);
    assert_eq!(lab.row("developer-coupon").work.len(), 1);
}

/// 남의 깨진 변경이 슬롯에 있어도 자기 내용만 꺼낸 사본에서 통과한다. 남의 것은 그대로 남는다.
#[test]
fn anothers_broken_change_does_not_fail_the_test() {
    let lab = three("tests-copy");
    let first = lab.assigned("developer-coupon", "T-0001");
    let second = lab.assigned("developer-web", "T-0002");
    state(&lab, &first, "coupon", "ok 하나\n");
    state(&lab, &second, "web", "깨진 중\n");
    lab.slots.git(&lab.slot(), &["add", "web/state"]);
    lab.fill_round(&first, "T-0001/01-developer.md", "한 일");
    let out = lab.shell(&first, "pm session submit").ok();
    assert!(out.starts_with("시험 시작: coupon, order, web (사본에서. 이 슬롯에 남의 변경 1개)\n시험: coupon 통과, order 통과, web 통과\n커밋: "), "{out}");
    assert_eq!(lab.files_of("HEAD"), ["coupon/state"]);
    assert_eq!(lab.slots.git(&lab.slot(), &["status", "--porcelain"]), "M  web/state\n");
    assert_eq!(lab.slots.git(&lab.slot(), &["branch", "--list", "--format=%(refname:short)"]).lines().filter(|name| name.contains("copy")).count(), 0);
    assert!(copy(&lab).exists());
    // 자기 것이 깨졌으면 사본에서도 실패한다.
    lab.fill_round(&second, "T-0002/01-developer.md", "한 일");
    let text = lab.shell(&second, "pm session submit").exits(1);
    assert!(text.contains("시험: web 실패"), "{text}");
}

/// 범용이 두 모듈을 고치면 둘의 시험, 공용 파일만 고치면 저장소의 검증 명령, 시험이 없는 모듈이면 그 사실이 남는다.
#[test]
fn shared_files_run_the_whole_and_untested_modules_are_recorded() {
    let lab = three("tests-shared");
    lab.module("doc", &["doc/**"], &[], "");
    let session = lab.assigned("developer", "T-0001");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    state(&lab, &session, "coupon", "ok 하나\n");
    lab.edit(&session, &lab.slot().join("doc/a.txt"), "글\n").ok();
    lab.edit(&session, &lab.slot().join("shared.txt"), "공용\n").ok();
    let out = lab.shell(&session, "pm session submit --commit-only '두 모듈'").ok();
    assert!(out.contains("시험: coupon 통과, order 통과, web 통과, doc 시험 없음\n"), "{out}");
    lab.edit(&session, &lab.slot().join("shared.txt"), "공용 둘\n").ok();
    let out = lab.shell(&session, "pm session submit").ok();
    assert!(out.starts_with("시험 시작: 전체\n시험: 전체 통과\n"), "{out}");
    let record = submit_records(&std::fs::read_to_string(lab.round("T-0001/01-developer.md")).unwrap()).remove(0);
    assert_eq!(record.no_tests(), ["doc"]);
    assert_eq!(record.tests.len(), 4);

    // 리뷰가 볼 곳에도 나온다.
    lab.shell(PM_SESSION, "pm session assign developer T-0002 '글'").ok();
    lab.fill_round(&session, "T-0002/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    lab.shell(PM_SESSION, "pm session assign code-reviewer C-coupon '본다'").ok();
    let joined = lab.join(&lab.launched());
    assert!(joined.contains("시험이 없는 모듈: doc"), "{joined}");
}

/// 읽을 수 없는 모듈 문서가 있으면 돌릴 시험을 알 수 없어 멈춘다.
#[test]
fn an_unreadable_document_stops_the_submit() {
    let lab = three("tests-unread");
    let session = lab.assigned("developer", "T-0001");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    state(&lab, &session, "coupon", "ok 하나\n");
    lab.doc("order", "title: 주문\ntype: module\nrepo: shop\ncovers: [order/**]\ntest: 3\n", "본문\n");
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("모듈 문서를 읽을 수 없어 돌릴 시험을 정하지 못한다") && text.contains("order.md"), "{text}");
    assert_eq!(lab.slot_commits().len(), 1);
}

/// 맡은 일을 보여 주는 끝에 시험이 도는 동안의 시간 한도를 알려 준다.
#[test]
fn the_time_limit_is_told_where_the_submit_is_named() {
    let lab = three("tests-limit");
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    let session = lab.launched();
    let joined = lab.join(&session);
    assert!(joined.contains("시간 한도"), "{joined}");
    lab.shell(PM_SESSION, "pm session assign developer T-0002 '글'").ok();
    assert!(lab.shell(&session, "pm session inbox").ok().contains("시간 한도"));
}

/// 시험하는 도중의 Ctrl+C 와 강제로 끊긴 명령은 아무것도 커밋하지 않는다. 남은 사본은 다음 제출이 이어받아 하나뿐이다.
#[cfg(unix)]
#[test]
fn a_cut_submit_leaves_one_copy_and_no_commit() {
    let lab = three("tests-cut");
    let session = lab.assigned("developer-web", "T-0001");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    state(&lab, &session, "web", "ok 하나\n");
    let other = lab.assigned("developer-coupon", "T-0002");
    state(&lab, &other, "coupon", "고치는 중\n");
    let before = (lab.slot_commits(), lab.mails().len(), lab.editing(), lab.slots.git(&lab.slot(), &["status", "--porcelain"]));
    for (signal, code) in [("INT", 130), ("KILL", -1)] {
        lab.module("web", &["web/**"], &["order"], &format!("kill -{signal} $PPID"));
        lab.shell(&session, "pm session submit").exits(code);
        assert_eq!((lab.slot_commits(), lab.mails().len(), lab.editing(), lab.slots.git(&lab.slot(), &["status", "--porcelain"])), before, "{signal}");
        assert_eq!(std::fs::read_dir(copy(&lab).parent().unwrap()).unwrap().count(), 1);
        std::fs::write(copy(&lab).join(".git/index.lock"), "").unwrap();
    }
    lab.module("web", &["web/**"], &["order"], &passes("web"));
    lab.shell(&session, "pm session submit").ok();
    assert_eq!(lab.files_of("HEAD"), ["web/state"]);
    assert_eq!(std::fs::read_dir(copy(&lab).parent().unwrap()).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(lab.home.join(".project_manager/.local/tmp")).unwrap().flatten().filter(|entry| !entry.file_name().to_string_lossy().starts_with("T-")).count(), 0, "커밋할 때의 임시 폴더");
}

/// 떨어진 커밋에 있는 submodule `lib` 와 그 모듈 문서를 더한다.
fn with_library(lab: &SessionLab) {
    let (tree, inner) = (lab.slot(), lab.slot().join("lib"));
    write(&inner.join("f.txt"), "처음\n");
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-q", "-m", "inner"], &["checkout", "-q", "--detach"]] {
        lab.slots.git(&inner, args);
    }
    write(&tree.join(".gitmodules"), "[submodule \"lib\"]\n\tpath = lib\n\turl = ./lib\n");
    for args in [&["add", ".gitmodules", "lib"][..], &["submodule", "-q", "init", "lib"], &["commit", "-q", "-m", "lib"]] {
        lab.slots.git(&tree, args);
    }
    lab.module("lib", &["lib/**"], &[], "git -C lib grep --no-index -q 고침 -- f.txt");
}

/// submodule 의 파일을 고친 제출은 안쪽의 작업 브랜치에 커밋하고 바깥 커밋이 그것을 가리킨다.
#[test]
fn a_submodule_change_is_committed_inside_first() {
    let lab = three("tests-submodule");
    with_library(&lab);
    let (tree, inner) = (lab.slot(), lab.slot().join("lib"));
    let session = lab.assigned("developer-lib", "T-0001");
    lab.edit(&session, &inner.join("f.txt"), "고침\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let out = lab.shell(&session, "pm session submit").ok();
    assert!(out.contains("시험: lib 통과\n"), "{out}");
    let commit = lab.slots.git(&inner, &["rev-parse", "task/coupon"]);
    assert!(lab.slots.git(&tree, &["ls-tree", "HEAD", "lib"]).contains(commit.trim()));
    assert_eq!(lab.slots.git(&tree, &["status", "--porcelain"]), "");
}

/// 슬롯에서 시험하는 동안 다른 세션이 고친 파일이 생기면 커밋하지 않는다. 다시 부르면 그것이 없는 사본에서 돈다. 시험이 남긴 산출물은 막지 않는다.
#[test]
fn a_change_made_during_the_test_is_not_trusted() {
    let lab = three("tests-during");
    let session = lab.assigned("developer-web", "T-0001");
    let other = lab.assigned("developer-coupon", "T-0002");
    // 표시만 있고 아직 변경이 없는 남의 파일. 시험 명령이 도는 동안 그 파일이 생긴다.
    let late = lab.slot().join("coupon/new.txt");
    lab.edit(&other, &late, "잠깐\n").ok();
    std::fs::remove_file(&late).unwrap();
    lab.module("web", &["web/**"], &["order"], "git config -f coupon/new.txt a.b ok");
    state(&lab, &session, "web", "ok 하나\n");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let before = (lab.slot_commits(), lab.mails().len(), lab.editing(), std::fs::read_to_string(lab.round("T-0001/01-developer.md")).unwrap());
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("시험하는 동안 다른 세션이 파일을 고쳤다") && text.contains("\n  coupon/new.txt (developer-coupon)"), "{text}");
    assert_eq!((lab.slot_commits(), lab.mails().len(), lab.editing(), std::fs::read_to_string(lab.round("T-0001/01-developer.md")).unwrap()), before);
    lab.module("web", &["web/**"], &["order"], "git grep --no-index -q ok -- coupon/new.txt");
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("사본에서") && text.contains("시험: web 실패"), "{text}");

    std::fs::remove_file(&late).unwrap();
    lab.module("web", &["web/**"], &["order"], "git config -f report.xml a.b ok");
    lab.shell(&session, "pm session submit").ok();
    assert_eq!(lab.files_of("HEAD"), ["web/state"]);
    assert_eq!(lab.slots.git(&lab.slot(), &["status", "--porcelain"]), "?? report.xml\n");
}

/// 시험이 제출할 파일을 바꾸면 커밋하지 않고, 그 결과를 전체 시험의 기록에도 적지 않는다.
#[test]
fn a_submission_changed_by_its_tests_leaves_no_record() {
    let lab = SessionLab::new("tests-self");
    lab.pm(None, &["config", "verify", "shop", "command: git config -f a/x.txt a.b c"]).ok();
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "[a]\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let before = lab.slot_commits();
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("시험하는 동안 파일이 바뀌었다"), "{text}");
    assert_eq!(lab.slot_commits(), before);
    assert!(pm_infra::regression_store::read_rows(&lab.engine_home()).unwrap().is_empty());
}

/// 커밋 훅이 내용을 바꾸면 시험하지 않은 커밋이라 멈추고, 확인한 뒤 다시 부르면 그 커밋으로 끝난다. 남이 올려 둔 것은 그대로다.
#[test]
fn a_commit_changed_by_a_hook_can_be_submitted_again() {
    let lab = three("tests-hook");
    let session = lab.assigned("developer-web", "T-0001");
    let other = lab.assigned("developer-coupon", "T-0002");
    lab.edit(&other, &lab.slot().join("coupon/state"), "ok 남의 것\n").ok();
    lab.slots.git(&lab.slot(), &["add", "coupon/state"]);
    state(&lab, &session, "web", "ok 하나\n");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let script = "echo 'ok 훅' >> web/state\necho 새것 > made.txt\ngit add web/state made.txt\n";
    lab.git_hook("pre-commit", script);
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("시험한 것과 다르다(커밋 훅이 바꾼 파일: made.txt, web/state)"), "{text}");
    assert_eq!((lab.slot_commits().len(), lab.row("developer-web").work.len()), (2, 1));
    assert_eq!(lab.slots.git(&lab.slot(), &["status", "--porcelain"]), "M  coupon/state\n");
    let out = lab.shell(&session, "pm session submit").ok();
    assert!(out.starts_with("커밋: 없음 (바뀐 파일 없음)\n제출: T-0001 → pm"), "{out}");
    assert_eq!(lab.slot_commits().len(), 2);
    let record = submit_records(&std::fs::read_to_string(lab.round("T-0001/01-developer.md")).unwrap()).remove(0);
    assert_eq!((record.commits.len(), record.tests.len()), (1, 0), "훅이 바꾼 내용을 시험했다고 적지 않는다");
}

/// 일하는 도중 `needs` 가 없는 이름을 가리키면 빠지는 시험이 있어 멈춘다. 다른 저장소의 문제는 막지 않는다.
#[test]
fn a_broken_needs_stops_the_submit() {
    let lab = three("tests-needs-broken");
    let session = lab.assigned("developer-coupon", "T-0001");
    state(&lab, &session, "coupon", "ok 하나\n");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.module("order", &["order/**"], &["coupom"], &passes("order"));
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("돌릴 시험을 정하지 못한다") && text.contains("domain/order.md") && text.contains("coupom"), "{text}");
    assert_eq!(lab.slot_commits().len(), 1);
    lab.module("order", &["order/**"], &["coupon"], &passes("order"));
    lab.doc("far", "title: 먼 곳\ntype: module\nrepo: elsewhere\ncovers: [x/**]\nneeds: [nowhere]\n", "본문\n");
    let out = lab.shell(&session, "pm session submit").ok();
    assert!(out.contains("시험: coupon 통과, order 통과, web 통과\n"), "{out}");
}

/// 시험 사본을 지우지 못하면 슬롯, 대여 기록, 브랜치가 그대로 남고, 다시 부르면 처음부터 이어 간다.
#[test]
fn a_slot_is_kept_until_its_copy_is_gone() {
    let lab = three("tests-copy-stuck");
    write(&copy(&lab).join("inner/built"), "산출\n");
    let branches = || lab.slots.git(&lab.slot(), &["for-each-ref", "--format=%(refname)", "refs/heads"]);
    let remove = |extra: &[&str]| lab.pm(None, &[&["config", "worktree", "remove", SLOT, "--user-ack", SLOT][..], extra].concat());
    // 거절된 지우기는 사본을 건드리지 않는다.
    write(&lab.slot().join("loose.txt"), "남은 것\n");
    remove(&["--force"]).exits(1);
    assert!(copy(&lab).join("inner/built").exists());
    std::fs::remove_file(lab.slot().join("loose.txt")).unwrap();

    let before = (branches(), lab.records().leases);
    // 폴더가 아닌 것은 지우지 않으므로 그 자리의 파일이 지우기를 막는다.
    std::fs::remove_dir_all(copy(&lab)).unwrap();
    write(&copy(&lab), "파일\n");
    let text = remove(&["--force"]).exits(1);
    assert!(text.contains("test-copies"), "{text}");
    assert_eq!((branches(), lab.records().leases), before);
    std::fs::remove_file(copy(&lab)).unwrap();
    write(&copy(&lab).join("inner/built"), "산출\n");
    remove(&["--force"]).ok();
    assert!(!lab.slot().exists() && !copy(&lab).exists() && lab.records().leases.is_empty());
}

/// 안쪽만 커밋되고 바깥 커밋이 거절된 뒤 다시 부르면, 안쪽에 새 커밋 없이 바깥 커밋이 그것을 가리킨다.
#[test]
fn a_refused_outer_commit_resumes_from_the_inner_one() {
    let lab = three("tests-inner-only");
    with_library(&lab);
    let inner = lab.slot().join("lib");
    let session = lab.assigned("developer-lib", "T-0001");
    lab.edit(&session, &inner.join("f.txt"), "고침\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let hook = lab.git_hook("pre-commit", "echo 막음 >&2\nexit 1\n");
    let before = lab.slot_commits();
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("git 이 커밋을 받지 않았다") && text.contains("막음"), "{text}");
    let commit = lab.slots.git(&inner, &["rev-parse", "task/coupon"]);
    assert_eq!((lab.slot_commits(), lab.slots.git(&inner, &["log", "-1", "--format=%s", "task/coupon"]).contains("T-0001")), (before, true));
    std::fs::remove_file(&hook).unwrap();
    lab.shell(&session, "pm session submit").ok();
    assert_eq!(lab.slots.git(&inner, &["rev-parse", "task/coupon"]), commit);
    assert!(lab.slots.git(&lab.slot(), &["ls-tree", "HEAD", "lib"]).contains(commit.trim()));
}
