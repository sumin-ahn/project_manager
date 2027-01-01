//! task, 모듈, 세션의 `#` 뒤를 바꾸기와 그 거절(AT-012).

use crate::common::Run;
use crate::session_reviewer::Two;
use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, TASK};

fn refused(run: &Run, wanted: &str) {
    assert!(run.code == 1 && run.err.contains(wanted) && run.err.ends_with("바뀐 것 없음\n"), "{wanted}\n{run:?}");
}

/// 모듈 문서 둘과 그 모듈의 세션이 있는 홈.
fn with_modules(tag: &str) -> (SessionLab, String) {
    let lab = SessionLab::new(tag);
    lab.module("order", &["a/**"], &[], "");
    lab.module("order-x", &["b/**"], &["order"], "");
    lab.doc("guide", "title: 안내\ntype: guide\n", "[[order]] 와 [[order|주문]], [글](order.md), [[order-x]], order 라는 낱말\n");
    lab.open_pm();
    let session = lab.assigned("developer-order", "T-0001");
    (lab, session)
}

#[test]
fn a_task_is_renamed_with_its_tickets_and_records() {
    let (lab, session) = SessionLab::developing("claude", "rename-task");
    lab.pm(None, &["config", "task", "todo", "add", TASK, "할 일"]).ok();
    lab.pm(None, &["config", "task", "new", "other"]).ok();
    refused(&lab.rename(&["config", "task", "rename", TASK, "other"]), "task other 이 이미 있다");
    refused(&lab.rename(&["config", "task", "rename", "mian", "doc"]), "task mian 이 없다. 있는 task: main, other");
    refused(&lab.rename(&["config", "task", "rename", TASK, "a/b"]), "");
    let done = lab.rename(&["config", "task", "rename", TASK, "coupon"]);
    assert_eq!(done.code, 0, "{done:?}");
    assert!(done.out.starts_with("바꾼 것\n  main → coupon\n  티켓 2\n  도는 세션의 이름이나 맡은 일: pm, developer (T-0001)\n그대로 두는 것\n  지난 커밋의 글, 지난 log 의 (task:main)"), "{}", done.out);
    let records = lab.records();
    assert_eq!((records.task_now(TASK), records.named("coupon", "developer").unwrap().session.as_str()), ("coupon", session.as_str()));
    assert!(records.leases.iter().all(|lease| lease.session == "coupon"));
    let ticket = std::fs::read_to_string(lab.board().join("tickets/claimed/T-0001-x.md")).unwrap();
    assert!(ticket.contains("claimed_by: t@t/coupon\n") && ticket.contains("created_by: t@t/coupon\n"), "{ticket}");
    assert!(lab.pm(None, &["config", "task", "todo", "list", "coupon"]).ok().contains("할 일"));
    assert!(!lab.home.join(".project_manager/.local/tasks/main").exists());
    // 이미 바꾼 것을 다시 부르면 맞출 것이 없다. 자기 지난 이름으로는 돌아가고, 남은 쓰지 못한다.
    let again = lab.rename(&["config", "task", "rename", TASK, "coupon"]);
    assert_eq!((again.code, again.out.as_str()), (0, "main 는 이미 coupon 로 바뀌었다\n바꿀 것이 없다\n"));
    refused(&lab.rename(&["config", "task", "rename", "other", TASK]), "main 은 task coupon 의 지난 이름이라 쓸 수 없다");
    refused(&lab.rename(&["config", "task", "rename", TASK, "third"]), "`pm config task rename coupon third`");
    assert_eq!(lab.rename(&["config", "task", "rename", "coupon", TASK]).code, 0);
    assert_eq!(lab.records().task_names(TASK), [TASK, "coupon"]);
}

#[test]
fn a_module_is_renamed_with_its_sessions_links_and_settings() {
    let (lab, session) = with_modules("rename-module");
    let conf = lab.home.join(".project_manager/local.conf");
    let before = std::fs::read_to_string(&conf).unwrap();
    write(&conf, &format!("{before}delegate.developer.order.model=opus\ndelegate.developer.order-x.model=haiku\n"));
    // 제목이 숫자로 끝나는 티켓의 라운드에 적힌 링크.
    crate::board_edit::put(&lab, "open", "T-0008-phase-2", "phase 2", "");
    write(&lab.board().join("tickets/rounds/T-0008/01-architect.md"), "[글](../../../../wiki/domain/order.md)\n");
    lab.commit_board("링크");
    let done = lab.rename(&["session", "rename", "developer-order", "developer-sales"]);
    assert!(done.out.contains("  산 티켓에 적힌 문서 링크 1곳 (T-0008)\n"), "{}", done.out);
    assert_eq!(done.code, 0, "{done:?}");
    assert!(done.out.contains("  order → sales\n  다른 티켓과 문서의 글 4곳 (파일 2개)\n  도는 세션의 이름이나 맡은 일: developer-order (T-0001)\n"), "{}", done.out);
    let records = lab.records();
    let row = records.named(TASK, "developer-sales").unwrap();
    assert_eq!((row.session.as_str(), row.formerly.as_slice(), row.work[0].module.as_deref()), (session.as_str(), &["developer-order".to_string()][..], Some("sales")));
    let doc = lab.read(".project_manager/wiki/domain/sales.md");
    assert!(doc.contains("formerly: [order]\n") && !lab.home.join(".project_manager/wiki/domain/order.md").exists(), "{doc}");
    assert!(lab.read(".project_manager/wiki/domain/order-x.md").contains("needs: [sales]\n"));
    assert!(lab.read(".project_manager/wiki/domain/guide.md").ends_with("[[sales]] 와 [[sales|주문]], [글](sales.md), [[order-x]], order 라는 낱말\n"));
    assert_eq!(std::fs::read_to_string(&conf).unwrap(), format!("{before}delegate.developer.sales.model=opus\ndelegate.developer.order-x.model=haiku\n"));
    assert!(lab.slots.git(&lab.home, &["log", "-1", "--format=%s"]).starts_with("이름 바꾸기 order → sales"));
    // 지난 이름의 새 모듈 문서는 문서의 확인에 걸린다.
    lab.module("order", &["c/**"], &[], "");
    let taken = lab.pm(Some(PM_SESSION), &["session", "assign", "developer-sales", "T-0002", "글"]).exits(1);
    assert!(taken.contains("order"), "{taken}");
}

#[test]
fn only_modules_and_marks_can_be_renamed() {
    let (lab, _) = with_modules("rename-refuse");
    for (old, new, wanted) in [
        ("developer-order", "developer-order-x", "모듈 order-x 의 문서가 이미 있다"),
        ("developer-gone", "developer-sales", "모듈 gone 이 없다. 있는 모듈: "),
        ("developer-order-hard", "developer-sales", "`pm session rename developer-order developer-sales`"),
        ("developer-order", "developer-order-hard", "난이도는 이름으로 바꾸지 않는다"),
        ("pm", "qa", "역할은 바꾸지 않는다"),
        ("developer-order", "developer-order", "지금 이름과 같다"),
        ("code-reviewer#2", "code-reviewer#3", "이 프로젝트 에 code-reviewer#2 세션이 없다. 있는 세션: 없음"),
    ] {
        refused(&lab.rename(&["session", "rename", old, new]), wanted);
    }
    // 첫 세션에 붙이고, 바꾸고, 뗀다. 다른 task 의 같은 이름은 그대로다.
    for (old, new) in [("developer-order", "developer-order#refund"), ("developer-order#refund", "developer-order#pay"), ("developer-order#pay", "developer-order")] {
        assert_eq!(lab.rename(&["session", "rename", old, new]).code, 0, "{old}");
        assert!(lab.records().named(TASK, new).is_some_and(|row| !row.work.is_empty()));
    }
    assert_eq!(lab.row("developer-order").formerly, ["developer-order#refund", "developer-order#pay"]);
    let unknown = lab.pm(None, &["session", "rename", "developer-order", "developer-order#a"]).exits(1);
    assert!(unknown.contains("--task <task>"), "{unknown}");
    lab.pm(None, &["session", "rename", "developer-order", "developer-order#a", "--task", TASK]).ok();
}

/// 프로젝트에 하나인 Reviewer 는 어느 PM 이나 이름을 바꾼다. 리뷰와 기다리는 리뷰는 그대로이고, 옛 이름으로 맡겨도 하나 더 뜨지 않는다.
#[test]
fn renaming_the_reviewer_keeps_every_review() {
    let (two, reviewer) = Two::with_both("claude", "rename-reviewer");
    let lab = &two.lab;
    // 전체 시험을 기다리는 리뷰.
    let work = lab.row("code-reviewer").work[1].clone();
    pm_infra::pool_store::edit_records(&lab.engine_home(), |records| {
        records.named_mut("", "code-reviewer").unwrap().work.pop();
        let lease = records.leases.iter_mut().find(|lease| Some(&lease.slot) == work.slot.as_ref()).unwrap();
        lease.waiting = [("code-reviewer", "환율을 본다"), ("code-reviewer#ux", "화면을 본다")].map(|(name, text)| pm_core::worktree_records::Waiting { cluster: "C-rate".into(), name: name.into(), text: text.into(), harness: None, model: None, new: false, since: "2026-12-01T00:00:00+00:00".into() }).to_vec();
        Ok(())
    })
    .unwrap();
    // 기다리는 리뷰가 쓸 이름으로는 바꾸지 못한다. 한 이름의 줄이 둘이 된다.
    let taken = lab.rename(&["session", "rename", "code-reviewer", "code-reviewer#ux"]);
    assert!(taken.code == 1 && taken.err.contains("code-reviewer#ux 에 맡길 리뷰가 전체 시험을 기다린다"), "{taken:?}");
    let done = lab.rename(&["session", "rename", "code-reviewer", "code-reviewer#2"]);
    assert_eq!(done.code, 0, "{done:?}");
    let records = lab.records();
    let row = records.named("billing", "code-reviewer#2").unwrap();
    assert_eq!((row.session.as_str(), row.task.as_str(), row.formerly.as_slice(), row.work.len()), (reviewer.as_str(), "", &["code-reviewer".to_string()][..], 1));
    let waiting: Vec<(&str, &str)> = records.leases.iter().flat_map(|lease| &lease.waiting).map(|waiting| (waiting.name.as_str(), waiting.text.as_str())).collect();
    assert_eq!(waiting, [("code-reviewer#2", "환율을 본다"), ("code-reviewer#ux", "화면을 본다")]);
    assert!(records.named("", "code-reviewer").is_none());
    // 옛 이름으로 부르면 새 이름을 알려 주고 하나 더 띄우지 않는다.
    let launches = lab.launches().len();
    for command in ["pm session send code-reviewer '이어서 본다'", "pm session assign code-reviewer C-coupon '이어서 본다'"] {
        let told = lab.shell(PM_SESSION, command).exits(1);
        assert!(told.contains("code-reviewer#2"), "{told}");
    }
    assert_eq!(lab.launches().len(), launches);
    assert_eq!(lab.records().sessions.iter().filter(|row| row.name.starts_with("code-reviewer")).count(), 1);
}

/// 다른 PC 가 바꾼 모듈을 받은 뒤의 첫 맡기기가 이 PC 의 세션 이름과 설정을 맞춘다.
#[test]
fn an_assignment_follows_a_module_renamed_elsewhere() {
    let (lab, session) = with_modules("rename-follow");
    let conf = lab.home.join(".project_manager/local.conf");
    let before = std::fs::read_to_string(&conf).unwrap();
    write(&conf, &format!("{before}delegate.developer.order.harness=claude\ndelegate.developer.order.model=opus\n"));
    let folder = lab.home.join(".project_manager/wiki/domain");
    let doc = std::fs::read_to_string(folder.join("order.md")).unwrap().replacen("type: module\n", "type: module\nformerly: [order]\n", 1);
    write(&folder.join("sales.md"), &doc);
    std::fs::remove_file(folder.join("order.md")).unwrap();
    write(&folder.join("order-x.md"), &std::fs::read_to_string(folder.join("order-x.md")).unwrap().replace("needs: [order]", "needs: [sales]"));
    lab.slots.git(&lab.home, &["add", "-A"]);
    lab.slots.git(&lab.home, &["commit", "-qm", "다른 PC"]);
    let old = lab.pm(Some(PM_SESSION), &["session", "assign", "developer-order", "T-0002", "글"]).exits(1);
    assert!(old.contains("developer-order 는 developer-sales 로 바뀌었다") && old.contains("session assign developer-sales T-0002 '글'`"), "{old}");
    let run = lab.pm(Some(PM_SESSION), &["session", "assign", "developer-sales", "T-0002", "글"]).run.unwrap();
    assert!(run.code == 0 && run.err.contains("모듈 order 은 sales 로 바뀌었다. 이 PC 의 세션 이름과 설정을 맞췄다"), "{run:?}");
    let row = lab.row("developer-sales");
    assert_eq!((row.session.as_str(), row.work.len()), (session.as_str(), 2));
    assert!(std::fs::read_to_string(&conf).unwrap().ends_with("delegate.developer.sales.harness=claude\ndelegate.developer.sales.model=opus\n"));
}

/// 띄운 뒤 등록하기 전에 이름을 바꿔도 하네스의 목록에서 그 세션을 찾고, 그 세션은 고친 명령으로 등록한다.
#[test]
fn a_session_renamed_before_it_joins_is_still_found() {
    let lab = SessionLab::new("rename-unjoined");
    lab.module("order", &["a/**"], &[], "");
    lab.open_pm();
    lab.shell(PM_SESSION, "pm session assign developer-order T-0001 '글'").ok();
    let session = lab.launches()[0].session.clone();
    assert_eq!(lab.rename(&["session", "rename", "developer-order", "developer-sales"]).code, 0);
    let listed = lab.pm(Some(PM_SESSION), &["session", "list"]).ok();
    assert!(listed.lines().any(|line| line.starts_with("developer-sales ") && !line.contains("닫힘")), "{listed}");
    let refused = lab.shell(&session, &format!("pm session join developer-order --task {TASK}")).exits(1);
    assert!(refused.contains(&format!("session join developer-sales --task {TASK}`")), "{refused}");
    lab.shell(&session, &format!("pm session join developer-sales --task {TASK}")).ok();
    assert_eq!(lab.row("developer-sales").session, session);
    assert!(lab.launches().len() == 1 && lab.records().sessions.len() == 2, "{CLUSTER}");
}

/// 첫 세션의 이름에 `#` 뒤를 붙인 뒤 묶음을 닫으면 배운 점은 그 세션이 받는다. 그 이름의 세션을 새로 띄우지 않는다.
#[test]
fn lessons_go_to_the_session_whose_mark_changed() {
    let (lab, developer) = crate::session_support::with_lessons("mark-lessons");
    assert_eq!(lab.rename(&["session", "rename", "developer-order", "developer-order#sales"]).code, 0);
    let launched = lab.launches().len();
    let closed = lab.pm(Some(PM_SESSION), &["finish", "--cluster", CLUSTER, "--task", TASK, "--why", "까닭"]).ok();
    assert!(closed.contains("배운 점 반영을 맡김: developer-order#sales ←"), "{closed}");
    assert_eq!(lab.launches().len(), launched);
    let row = lab.row("developer-order#sales");
    assert_eq!((row.session.as_str(), row.work.len()), (developer.as_str(), 1));
}

/// 이 이름의 세션이 지금 있으면 맡기기는 그 세션의 것이다. 다른 세션의 지난 이름으로 보지 않는다.
#[test]
fn an_assignment_reaches_the_session_that_has_the_name_now() {
    let (lab, _) = with_modules("rename-now");
    assert_eq!(lab.rename(&["session", "rename", "developer-order", "developer-order#a"]).code, 0);
    pm_infra::pool_store::edit_records(&lab.engine_home(), |records| {
        let mut row = records.named(TASK, "developer-order#a").unwrap().clone();
        records.last_session_id += 1;
        (row.id, row.name, row.formerly, row.session) = (records.last_session_id, "developer-order".to_string(), Vec::new(), String::new());
        row.work.clear();
        records.sessions.push(row);
        Ok(())
    })
    .unwrap();
    lab.pm(Some(PM_SESSION), &["session", "assign", "developer-order", "T-0002", "글"]).ok();
    assert_eq!(lab.row("developer-order").work[0].ticket.as_deref(), Some("T-0002"));
}
