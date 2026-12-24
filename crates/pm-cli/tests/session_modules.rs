//! 모듈과 QA 에 맡기기 — 이름, 모델, 맡은 파일, 알림(AT-014).

use crate::session_support::{write, SessionLab, CLUSTER, PASSING_VERIFY, PM_SESSION, SLOT};

const QA_FRONT: &str = "title: 시험\ntype: module\nrole: qa\nrepo: shop\ncovers: [checks/**]\n";

fn conf(lab: &SessionLab, lines: &str) {
    let path = lab.home.join(".project_manager/local.conf");
    let before = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{before}{lines}")).unwrap();
}

/// 티켓의 touches 를 바꾼다.
fn touches(lab: &SessionLab, id: &str, value: &str) {
    let path = lab.board().join(format!("tickets/claimed/{id}-x.md"));
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("touches: [a/x.txt]", &format!("touches: [{value}]"))).unwrap();
    lab.commit_board("touches");
}

fn refused(lab: &SessionLab, command: &str) -> String {
    let before = (lab.launches().len(), lab.mails().len(), lab.slots.git(&lab.board(), &["rev-parse", "HEAD"]));
    let text = lab.shell(PM_SESSION, command).exits(1);
    assert_eq!((lab.launches().len(), lab.mails().len(), lab.slots.git(&lab.board(), &["rev-parse", "HEAD"])), before, "{text}");
    text
}

/// 모듈에 맡기면 모듈의 모델로 뜨고, 등록의 출력에 맡은 파일과 모듈 문서의 내용이 나온다. 범위는 맡길 때의 것이 일에 남는다.
#[test]
fn a_module_is_assigned_with_its_model_and_bounds() {
    let lab = SessionLab::new("modules-assign");
    let doc = lab.module("order", &["a/**", "lib/**"], &[], PASSING_VERIFY);
    lab.doc("guide", "title: 안내\ntype: guide\ncovers: [other/**]\n", "상관없는 안내\n");
    conf(&lab, "delegate.developer.order.harness=claude\ndelegate.developer.order.model=order-model\n");
    lab.open_pm();
    let out = lab.shell(PM_SESSION, "pm session assign developer-order T-0001 '글'").ok();
    assert!(out.starts_with("맡김: developer-order ← T-0001"), "{out}");
    let session = lab.launched();
    assert_eq!(lab.launches().last().unwrap().option("--model"), Some("order-model"));
    let joined = lab.join(&session);
    assert!(joined.contains("  맡은 파일 shop: a/** lib/** 와 공용 파일\n"), "{joined}");
    assert!(joined.contains(&format!("=== {doc}\n")) && joined.contains("order 모듈의 본문이다."), "{joined}");
    assert!(!joined.contains("상관없는 안내"), "{joined}");
    let work = lab.row("developer-order").work.remove(0);
    assert_eq!((work.module.as_deref(), work.covers), (Some("order"), vec!["a/**".to_string(), "lib/**".to_string()]));

    // 모듈에 값이 없으면 역할의 값이다. 범용에게 맡기면 맡은 파일 줄이 없고, 티켓의 파일을 맡은 문서는 실린다.
    lab.module("web", &["web/**"], &[], "");
    lab.shell(PM_SESSION, "pm session assign developer T-0002 '글'").ok();
    assert_eq!(lab.launches().last().unwrap().option("--model"), Some("sonnet"));
    let joined = lab.join(&lab.launched());
    assert!(!joined.contains("맡은 파일") && joined.contains(&format!("=== {doc}\n")) && !joined.contains("web 모듈의 본문이다."), "{joined}");
}

/// 어려운 티켓은 모듈의 `hard` 값으로 간다. 모듈에 보통 값만 있으면 낮추지 않고 역할의 `hard` 값이다. 반만 적은 값은 거절이다.
#[test]
fn hard_tickets_never_fall_to_the_normal_model() {
    let lab = SessionLab::new("modules-hard");
    lab.module("order", &["a/**"], &[], "");
    lab.ticket("T-0001", "hard", "n/a");
    lab.commit_board("tier");
    conf(&lab, "delegate.developer.order.harness=claude\ndelegate.developer.order.model=order-model\n");
    lab.open_pm();
    let out = lab.shell(PM_SESSION, "pm session assign developer-order T-0001 '글'").ok();
    assert!(out.starts_with("맡김: developer-order-hard ← T-0001"), "{out}");
    assert_eq!(lab.launches().last().unwrap().option("--model"), Some("opus"));
    lab.shell(PM_SESSION, "pm session end developer-order-hard --force").ok();
    conf(&lab, "delegate.developer.order.hard.model=order-hard\n");
    let text = refused(&lab, "pm session assign developer-order T-0001 '글'");
    assert!(text.contains("delegate.developer.order.hard.harness"), "{text}");
}

/// 문서의 문제, 겹침, 없는 모듈, QA 문서의 이름은 아무것도 바꾸지 않고 멈춘다.
#[test]
fn broken_or_overlapping_documents_stop_the_assignment() {
    let lab = SessionLab::new("modules-stop");
    lab.module("order", &["a/**"], &[], "");
    lab.open_pm();
    let text = refused(&lab, "pm session assign developer-web T-0001 '글'");
    assert!(text.contains("저장소 shop 에 모듈 web 의 문서가 없다. 있는 모듈: order. 모듈 없이 맡기려면 이름을 developer 로 적는다"), "{text}");
    lab.doc("tests", QA_FRONT, "시험\n");
    let text = refused(&lab, "pm session assign developer-tests T-0001 '글'");
    assert!(text.contains("pm session assign qa <티켓이나 묶음> '<글>'"), "{text}");
    lab.module("ledger", &["a/x.txt"], &[], "");
    write(&lab.slot().join("a/x.txt"), "추적하는 파일\n");
    let text = refused(&lab, "pm session assign developer T-0001 '글'");
    assert!(text.contains("a/x.txt") && text.contains("ledger") && text.contains("order"), "{text}");
    lab.module("ledger", &["b/**"], &["nowhere"], "");
    let text = refused(&lab, "pm session assign developer T-0001 '글'");
    assert!(text.contains("nowhere") && text.contains("ledger.md"), "{text}");
    lab.module("ledger", &["b/**"], &[], "");
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
}

/// PM 이 고를 때 볼 사실 — 모듈 하나에 드는 일, 풀지 못한 touch, 함께 고치는 파일, 서로 기대는 모듈.
#[test]
fn notices_tell_what_the_pm_may_choose() {
    let lab = SessionLab::new("modules-notices");
    lab.module("order", &["a/**"], &["coupon"], "");
    lab.module("coupon", &["b/**"], &[], "");
    lab.open_pm();
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    assert!(out.contains("알림: 고칠 파일이 모두 order 모듈에 든다. `developer-order` 에게 맡길 수 있다\n"), "{out}");
    assert!(!out.contains("같은 슬롯의"), "{out}");
    touches(&lab, "T-0002", "b/y.txt, a/x.txt, work/none_7/z.txt");
    let out = lab.shell(PM_SESSION, "pm session assign developer-coupon T-0002 '글'").ok();
    assert!(out.contains("알림: T-0002 의 touches 를 파일로 풀지 못했다: work/none_7/z.txt ("), "{out}");
    assert!(out.contains("알림: 같은 슬롯의 developer(T-0001)도 a/x.txt 를 고친다\n"), "{out}");
    assert!(out.contains("알림: coupon 에 기대는 order 의 일이 같은 슬롯에 열려 있다(developer, T-0001)\n"), "{out}");
    assert!(!out.contains("모두 coupon 모듈에 든다"), "{out}");
}

/// QA 는 자기 문서의 파일만 고치고 네 절을 채워 낸다. 리뷰가 열린 묶음에는 맡기지 않는다.
#[test]
fn qa_works_from_its_own_document() {
    let lab = SessionLab::new("modules-qa");
    conf(&lab, "delegate.qa.harness=claude\ndelegate.qa.model=qa-model\n");
    lab.module("order", &["a/**"], &[], PASSING_VERIFY);
    lab.open_pm();
    let developer = lab.assigned("developer-order", "T-0001 T-0002");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    for id in ["T-0001", "T-0002"] {
        lab.fill_round(&developer, &format!("{id}/01-developer.md"), "한 일");
    }
    lab.shell(&developer, "pm session submit").ok();

    let out = lab.shell(PM_SESSION, "pm session assign qa T-0001 '빈 칸을 본다'").ok();
    assert!(out.contains("알림: 저장소 shop 에 role: qa 인 모듈 문서가 없어 시험 파일을 고치지 못한다\n"), "{out}");
    lab.shell(PM_SESSION, "pm session end qa --force").ok();
    let doc = lab.doc("tests", QA_FRONT, "시험의 본문이다.\n");
    let out = lab.shell(PM_SESSION, "pm session assign qa T-0001 '빈 칸을 본다'").ok();
    assert!(out.starts_with("맡김: qa ← T-0001") && !out.contains("알림:"), "{out}");
    assert_eq!(lab.launches().last().unwrap().option("--model"), Some("qa-model"));
    let qa = lab.launched();
    let joined = lab.join(&qa);
    assert!(joined.contains("  맡은 파일 shop: checks/**\n") && joined.contains(&format!("=== {doc}\n")) && joined.contains("  범위: git -C "), "{joined}");
    let round = lab.round("T-0001/02-qa.md");
    let form = std::fs::read_to_string(&round).unwrap();

    // 리뷰는 QA 가 끝나야 맡길 수 있다.
    let text = refused(&lab, &format!("pm session assign code-reviewer {CLUSTER} '글'"));
    assert!(text.contains("qa"), "{text}");
    let text = lab.shell(&qa, "pm session submit").exits(1);
    assert!(text.contains("T-0001: 02-qa.md 에"), "{text}");
    assert!(lab.edit(&qa, &lab.slot().join("a/x.txt"), "고침\n").denial().contains("order 모듈의 것이다"));
    lab.edit(&qa, &lab.slot().join("checks/one.txt"), "시험\n").ok();
    let filled: String = form.lines().map(|line| if line.trim_start().starts_with("- <") || line.trim_start().starts_with('<') { "- 확인함\n".to_string() } else { format!("{line}\n") }).collect();
    lab.edit(&qa, &round, &filled).ok();
    let out = lab.shell(&qa, "pm session submit T-0001 '시험을 더함'").ok();
    assert!(out.contains("제출: T-0001 → pm"), "{out}");
    assert_eq!(lab.files_of("HEAD"), ["checks/one.txt"]);

    lab.assigned_review(CLUSTER);
    let text = refused(&lab, "pm session assign qa T-0001 '글'");
    assert!(text.contains("리뷰"), "{text}");
}

/// 두 모듈이 한 슬롯에서 함께 일한다. 등록과 목록의 자리는 저마다의 것이다.
#[test]
fn modules_share_a_slot() {
    let lab = SessionLab::new("modules-share");
    lab.module("order", &["a/**"], &[], "");
    lab.module("web", &["b/**"], &[], "");
    lab.open_pm();
    let first = lab.assigned("developer-order", "T-0001");
    let second = lab.assigned("developer-web", "T-0002");
    lab.edit(&first, &lab.slot().join("a/x.txt"), "하나\n").ok();
    lab.edit(&second, &lab.slot().join("b/y.txt"), "둘\n").ok();
    let refused = lab.edit(&second, &lab.slot().join("a/z.txt"), "셋\n").denial();
    assert!(refused.contains("order 모듈의 것이다") && refused.contains("pm session send developer-order '<부탁>'"), "{refused}");
    // 셸로 만든 남의 모듈 파일은 제출에서 막힌다.
    write(&lab.slot().join("a/z.txt"), "셋\n");
    lab.fill_round(&second, "T-0002/01-developer.md", "한 일");
    let text = lab.shell(&second, "pm session submit T-0002 --add a/z.txt").exits(1);
    assert!(text.contains("이 세션이 고칠 수 없는 파일의 변경이 있다.") && text.contains("--leave a/z.txt`"), "{text}");
    lab.shell(&second, "pm session submit T-0002 --leave a/z.txt").ok();
    assert_eq!(lab.files_of("HEAD"), ["b/y.txt"]);
    assert!(lab.shell(PM_SESSION, "pm session list").ok().contains(SLOT));
}

/// 읽을 수 없는 모듈 문서가 있어도 모듈과 관계없는 역할은 등록한다. 모듈의 이름을 쓰는 세션은 까닭과 함께 멈춘다.
#[test]
fn a_broken_document_stops_only_module_sessions() {
    let lab = SessionLab::new("modules-join");
    lab.open_pm();
    write(&lab.home.join(".project_manager/wiki/domain/order.md"), "---\ntitle: [닫지 않음\n---\n본문\n");
    for (index, (name, code)) in [("code-reviewer", 0), ("architect", 0), ("developer-order", 1)].into_iter().enumerate() {
        let session = format!("77770000-0000-4000-8000-00000000000{index}");
        let text = lab.shell(&session, &format!("pm session join {name} --task main")).exits(code);
        assert_eq!((text.contains("order.md"), lab.records().named("main", name).is_some()), (code == 1, code == 0), "{name}\n{text}");
    }
}
