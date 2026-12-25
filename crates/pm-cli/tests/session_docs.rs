//! 배운 점과 PM 홈 문서 — 종결 뒤 맡기기, 문서만 커밋하는 제출(AT-016).

use crate::common;
use crate::session_review::finish_as_shown;
use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, SLOT};

const IDS: [&str; 2] = ["T-0001", "T-0002"];

/// `developer-order` 가 `lessons` 를 적어 T-0001 을, `developer` 가 T-0002 를 내고 리뷰가 끝난 홈. `wrong` 의 배운 점은 틀림이다.
fn reviewed(lab: &SessionLab, lessons: &[&str], file: &str, wrong: &[usize]) -> String {
    lab.open_pm();
    let order = lab.assigned("developer-order", "T-0001");
    if !file.is_empty() {
        lab.edit(&order, &lab.slot().join(file), "쿠폰\n").ok();
    }
    lab.fill_round_with(&order, "T-0001/01-developer.md", "한 일", lessons);
    lab.shell(&order, "pm session submit").ok();
    let other = lab.assigned("developer", "T-0002");
    lab.fill_round(&other, "T-0002/01-developer.md", "한 일");
    lab.shell(&other, "pm session submit").ok();
    let reviewer = lab.assigned_review(CLUSTER);
    for id in IDS {
        lab.write_review(&reviewer, &format!("{id}/02-code-reviewer.md"), &[], &[]);
    }
    lab.shell(&reviewer, "pm session submit").ok();
    let path = lab.round("T-0001/02-code-reviewer.md");
    let mut n = 0;
    let answered: String = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| {
            if !line.contains("<맞음|틀림>") {
                return format!("{line}\n");
            }
            n += 1;
            let answer = if wrong.contains(&n) { "틀림, 코드와 다르다" } else { "맞음" };
            format!("{}\n", line.replace("<맞음|틀림>, <까닭>", answer))
        })
        .collect();
    assert_eq!(n, lessons.len(), "{answered}");
    lab.edit(&reviewer, &path, &answered).ok();
    lab.shell(&reviewer, "pm session submit").ok();
    lab.shell(PM_SESSION, "pm session inbox").ok();
    order
}

/// 두 티켓의 touches 를 바꾼다.
fn touches(lab: &SessionLab, value: &str) {
    for id in IDS {
        let path = lab.board().join(format!("tickets/claimed/{id}-x.md"));
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("touches: [a/x.txt]", &format!("touches: [{value}]"))).unwrap();
    }
    lab.commit_board("touches");
}

fn home_files(lab: &SessionLab) -> Vec<String> {
    lab.slots.git(&lab.home, &["show", "--format=", "--name-only", "HEAD"]).lines().map(str::to_string).collect()
}

fn home_head(lab: &SessionLab) -> String {
    lab.slots.git(&lab.home, &["log", "-1", "--format=%s"]).trim().to_string()
}

/// 종결하면 틀리지 않은 배운 점이 그 모듈 세션의 일이 되고, 제출하면 고친 문서만 커밋된다.
#[test]
fn the_close_hands_lessons_to_the_module_session() {
    let lab = SessionLab::new("docs-close");
    let doc = lab.module("order", &["a/**"], &[], "");
    let order = reviewed(&lab, &["칸은 빈 글을 받지 않는다", "버릴 배운 점"], "a/x.txt", &[2]);
    write(&lab.home.join("unrelated.md"), "PM 이 쓰던 글\n");
    let copy = pm_infra::test_copy::copy_path(&lab.engine_home(), SLOT);
    assert!(copy.exists(), "리뷰를 맡길 때 꺼내 둔 사본");
    let out = finish_as_shown(&lab, &IDS);
    let (closed, after) = out.split_once("배운 점 반영을 맡김: ").unwrap_or_else(|| panic!("{out}"));
    assert!(after.starts_with(&format!("developer-order ← {doc} (1건, 메시지 ")) && after.contains("[완료] C-coupon 종결 완료.") && !closed.contains("종결 완료."), "{out}");
    assert!(out.contains("리뷰가 틀렸다고 적어 맡기지 않은 배운 점 1건: T-0001/02-code-reviewer.md\n"), "{out}");
    assert!(!copy.exists(), "종결이 시험 사본을 지운다");
    let work = lab.row("developer-order").work;
    assert_eq!((work.len(), work[0].doc.as_deref(), work[0].slot.as_deref()), (1, Some(doc.as_str()), None));

    let inbox = lab.shell(&order, "pm session inbox").ok();
    assert!(inbox.contains("칸은 빈 글을 받지 않는다") && !inbox.contains("버릴 배운 점") && inbox.contains(&format!("=== {doc}\n")), "{inbox}");
    // 배운 점을 맡은 동안에는 슬롯의 파일을 고치지 못한다.
    assert!(lab.edit(&order, &lab.slot().join("a/x.txt"), "더\n").denial().contains(&format!("{SLOT} 에 맡은 일이 없어")));
    let text = lab.shell(&order, "pm session submit").exits(1);
    assert!(text.contains(&format!("{doc} 에 고친 것이 없다")) && text.contains(&format!("pm session submit {doc} '<까닭>'")), "{text}");

    let path = lab.home.join(&doc);
    let before = std::fs::read_to_string(&path).unwrap();
    let refused = |text: &str, hint: &str| {
        lab.edit(&order, &path, text).ok();
        let head = lab.slots.git(&lab.home, &["rev-parse", "HEAD"]);
        let shown = lab.shell(&order, "pm session submit").exits(1);
        assert!(shown.contains(hint) && shown.contains("order.md"), "{hint}\n{shown}");
        assert_eq!(lab.slots.git(&lab.home, &["rev-parse", "HEAD"]), head);
    };
    refused(&before.replace("a/**", "a/**, b/**"), "covers");
    refused(&format!("{before}{}", "줄\n".repeat(200)), "200줄");
    refused(&format!("{before}{}\n", "가".repeat(20_001)), "20000자까지다");
    lab.edit(&order, &path, &format!("{before}빈 글은 받지 않는다.\n")).ok();
    assert_eq!(lab.records().home_editing, [(doc.clone(), lab.row("developer-order").id)]);
    let list = lab.shell(PM_SESSION, "pm session list").ok();
    assert!(list.contains("고치는 중인 파일 (PM 홈)") && list.contains(&doc), "{list}");
    let out = lab.shell(&order, "pm session submit").ok();
    assert!(out.starts_with(&format!("문서: {doc} (홈 커밋 ")) && out.contains(&format!("제출: {doc} → pm")), "{out}");
    assert_eq!((home_files(&lab), home_head(&lab)), (vec![doc.clone()], "배운 점 반영: order (T-0001)".to_string()));
    assert!(lab.slots.git(&lab.home, &["status", "--porcelain", "--", "unrelated.md"]).starts_with("??"));
    assert!(lab.records().home_editing.is_empty() && lab.row("developer-order").work.is_empty());
    assert!(lab.shell(PM_SESSION, "pm session inbox").ok().contains(&format!("문서 반영: {doc}")));
}

/// 고칠 것이 없으면 까닭으로 낸다. 이미 넘던 문서를 줄이는 제출은 받는다.
#[test]
fn nothing_to_fix_is_submitted_with_a_reason() {
    let lab = SessionLab::new("docs-none");
    let doc = lab.module("order", &["a/**"], &[], "");
    let long = std::fs::read_to_string(lab.home.join(&doc)).unwrap() + &"긴 줄\n".repeat(260);
    write(&lab.home.join(&doc), &long);
    lab.slots.git(&lab.home, &["commit", "-q", "-am", "긴 문서"]);
    let order = reviewed(&lab, &["이미 적힌 사실"], "a/x.txt", &[]);
    finish_as_shown(&lab, &IDS);
    let commit = lab.slots.git(&lab.home, &["rev-parse", "HEAD"]);
    let out = lab.shell(&order, "pm session submit order.md '이미 적혀 있다'").ok();
    assert!(out.contains(&format!("제출: {doc} → pm")), "{out}");
    assert_eq!(lab.slots.git(&lab.home, &["rev-parse", "HEAD"]), commit);
    let inbox = lab.shell(PM_SESSION, "pm session inbox").ok();
    assert!(inbox.contains(&format!("문서를 고치지 않음: {doc}")) && inbox.contains("이미 적혀 있다"), "{inbox}");

    lab.shell(PM_SESSION, "pm session assign developer-order T-0001 '글'").exits(1);
    lab.ticket("T-0003", "normal", "n/a");
    lab.cluster(&["T-0003"]);
    lab.commit_board("다음 묶음");
    lab.shell(PM_SESSION, "pm session assign developer-order T-0003 '글'").ok();
    lab.edit(&order, &lab.home.join(&doc), &long.replacen("긴 줄\n", "", 10)).ok();
    lab.fill_round(&order, "T-0003/01-developer.md", "한 일");
    let out = lab.shell(&order, "pm session submit T-0003").ok();
    assert!(out.contains(&format!("문서: {doc} (홈 커밋 ")) && out.contains("제출: T-0003 → pm"), "{out}");
    assert_eq!(home_files(&lab), [doc]);
}

/// 맡길 문서가 없거나 세션을 띄우지 못해도 종결은 끝나고, 배운 점이 남은 자리를 알려 준다.
#[test]
fn lessons_that_cannot_be_handed_over_are_named() {
    let lab = SessionLab::new("docs-left");
    lab.module("order", &["a/**"], &[], "");
    touches(&lab, "shared.txt");
    reviewed(&lab, &["공용 파일의 사실"], "shared.txt", &[]);
    let out = finish_as_shown(&lab, &IDS);
    assert!(out.contains("담은 문서가 없는 파일: shared.txt (배운 점 1건은 T-0001/01-developer.md 에 남아 있다)\n"), "{out}");
    assert!(lab.row("developer-order").work.is_empty());

    let lab = SessionLab::new("docs-no-files");
    lab.module("order", &["a/**"], &[], "");
    touches(&lab, "");
    reviewed(&lab, &["조사한 사실"], "", &[]);
    let out = finish_as_shown(&lab, &IDS);
    assert!(out.contains("배운 점 1건은 커밋한 파일이 없어 맡길 문서를 정하지 못했다. T-0001/01-developer.md 에 남아 있다\n"), "{out}");

    let lab = SessionLab::new("docs-unreached");
    let doc = lab.module("order", &["a/**"], &[], "");
    let order = reviewed(&lab, &["칸의 사실"], "a/x.txt", &[]);
    lab.set_status(&order, Some("idle"));
    lab.shell(PM_SESSION, "pm session end developer-order --force").ok();
    lab.fail_harness("bg", Some("한도 초과"));
    let out = finish_as_shown(&lab, &IDS);
    assert!(out.contains(&format!("배운 점을 맡기지 못함: developer-order ← {doc} (")) && out.contains("). T-0001/01-developer.md 에 남아 있다\n"), "{out}");
    assert!(out.contains("[완료]"), "{out}");
    assert!(lab.records().named("main", "developer-order").is_none_or(|row| row.work.is_empty()), "{}", lab.slots.leases());
}

/// 모듈 문서가 아닌 문서는 범용 구현 세션의 일이 된다. 한 세션의 문서 여럿은 편지 하나다.
#[test]
fn other_documents_go_to_the_general_developer() {
    let lab = SessionLab::new("docs-general");
    lab.module("order", &["b/**"], &[], "");
    let front = |title: &str| format!("title: {title}\ntype: guide\ncovers: [a/**]\n");
    let docs = [lab.doc("one", &front("하나"), "하나\n"), lab.doc("two", &front("둘"), "둘\n")];
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001 T-0002");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round_with(&developer, "T-0001/01-developer.md", "한 일", &["첫째 사실", "둘째 사실"]);
    lab.fill_round(&developer, "T-0002/01-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();
    let reviewer = lab.assigned_review(CLUSTER);
    for id in IDS {
        lab.write_review(&reviewer, &format!("{id}/02-code-reviewer.md"), &[], &[]);
    }
    lab.submit_review(&reviewer);
    lab.shell(PM_SESSION, "pm session inbox").ok();
    let mails = lab.mails().len();
    let out = finish_as_shown(&lab, &IDS);
    for doc in &docs {
        assert!(out.contains(&format!("배운 점 반영을 맡김: developer ← {doc} (2건, 메시지 {})\n", mails + 1)), "{out}");
    }
    assert_eq!(lab.mails().len(), mails + 1);
    lab.shell(&developer, "pm session inbox").ok();
    lab.edit(&developer, &lab.home.join(&docs[0]), "---\ntitle: 하나\ntype: guide\ncovers: [a/**]\n---\n첫째 사실과 둘째 사실\n").ok();
    // 다른 세션이 고치는 문서는 고치지 못한다.
    let refused = lab.edit(PM_SESSION, &lab.home.join(&docs[0]), "덮음\n").denial();
    assert!(refused.contains("developer 가 고치는 중이다"), "{refused}");
    let out = lab.shell(&developer, "pm session submit one.md").ok();
    assert!(out.contains(&format!("제출: {} → pm", docs[0])), "{out}");
    assert_eq!(lab.row("developer").work.iter().map(|work| work.doc.clone().unwrap()).collect::<Vec<_>>(), [docs[1].clone()]);
    lab.shell(&developer, "pm session submit '이미 있다'").ok();
    assert!(lab.row("developer").work.is_empty());
}

/// 종결을 다시 불러도 배운 점은 한 번만 맡긴다. 도중에 멈춘 종결을 이어서 부르면 앞에서 완료로 옮긴 티켓의 것도 맡긴다.
#[test]
fn a_repeated_close_hands_lessons_over_once() {
    let lab = SessionLab::new("docs-again");
    let doc = lab.module("order", &["a/**"], &[], "");
    reviewed(&lab, &["칸의 사실"], "a/x.txt", &[]);
    closable(&lab);
    let close = || lab.shell(PM_SESSION, &format!("pm finish --cluster {CLUSTER} --task main"));
    let handed = || handed(&lab).len();
    let hook = lab.git_hook("pre-merge-commit", "exit 1\n");
    let done = || lab.board().join("tickets/done/T-0001-x.md").exists();
    close().exits(1);
    assert_eq!((done(), handed()), (false, 0), "합치지 못하면 완료로 옮기지 않는다");
    std::fs::remove_file(&hook).unwrap();
    lab.slots.git(&lab.slots.tmp.0.join("integration"), &["reset", "-q", "--hard"]);
    // 완료로 적은 뒤 PM 홈 커밋에서 멈춘다.
    let hook = lab.home.join(".git/hooks/commit-msg");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    crate::common::fake_exec::write_executable(&hook, "#!/bin/sh\nexit 1\n".to_string());
    close().exits(1);
    assert_eq!((done(), handed()), (true, 0));
    std::fs::remove_file(&hook).unwrap();
    let out = close().exits(0);
    assert!(out.contains(&format!("배운 점 반영을 맡김: developer-order ← {doc} (1건")), "{out}");
    let out = close().exits(0);
    assert!(!out.contains("배운 점"), "{out}");
    assert_eq!(handed(), 1);
}

/// 종결 줄을 부를 수 있게 통합 브랜치의 작업 폴더를 두고 완료 조건을 채운다.
fn closable(lab: &SessionLab) {
    let integration = lab.slots.tmp.0.join("integration").display().to_string();
    lab.slots.git(&lab.slot(), &["worktree", "add", "-q", &integration, "main"]);
    for id in IDS {
        let path = lab.board().join(format!("tickets/claimed/{id}-x.md"));
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("- [ ] 구현", "- [x] 구현")).unwrap();
    }
}

/// 배운 점을 맡긴 편지들의 받는 이름.
fn handed(lab: &SessionLab) -> Vec<String> {
    lab.mails().into_iter().filter(|mail| mail.text.contains("칸의 사실")).map(|mail| mail.to_name).collect()
}

/// PM 홈 커밋이 실패한 뒤 PM 이 log 를 먼저 커밋해도, 다시 부른 종결이 배운 점을 맡긴다.
#[test]
fn a_log_committed_first_does_not_lose_lessons() {
    let lab = SessionLab::new("docs-early-log");
    lab.module("order", &["a/**"], &[], "");
    reviewed(&lab, &["칸의 사실"], "a/x.txt", &[]);
    closable(&lab);
    let close = || lab.shell(PM_SESSION, &format!("pm finish --cluster {CLUSTER} --task main"));
    let hook = lab.home.join(".git/hooks/commit-msg");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    crate::common::fake_exec::write_executable(&hook, "#!/bin/sh\nexit 1\n".to_string());
    close().exits(1);
    assert!(handed(&lab).is_empty());
    std::fs::remove_file(&hook).unwrap();
    lab.slots.git(&lab.home, &["commit", "-q", "-m", "PM 의 글", "--", ".project_manager/wiki/log/current.md"]);
    close().ok();
    assert_eq!(handed(&lab), ["developer-order"]);
}

/// PM 홈 커밋 뒤에 멈춘 종결을 다시 부르면 맡긴 편지가 없는 배운 점을 맡긴다. 받는 세션이 둘이면 못 받은 쪽에만 맡긴다. 모두 맡겼으면 다시
/// 맡기지 않는다.
#[test]
fn a_close_stopped_after_the_home_commit_hands_the_rest() {
    let lab = SessionLab::new("docs-late-stop");
    lab.module("order", &["a/**"], &[], "");
    lab.doc("general", "type: guide\ncovers: [a/**]\n", "");
    reviewed(&lab, &["칸의 사실"], "a/x.txt", &[]);
    closable(&lab);
    let close = || lab.shell(PM_SESSION, &format!("pm finish --cluster {CLUSTER} --task main")).exits(0);
    close();
    let both = handed(&lab);
    assert_eq!(both.len(), 2, "{both:?}");
    // 멈춘 자리는 편지가 거기까지만 적힌 것과 같다.
    let mail = lab.home.join(".project_manager/.local/mail.jsonl");
    let keep = |count: usize| {
        let text = std::fs::read_to_string(&mail).unwrap();
        let mut seen = 0;
        let kept: String = text.split_inclusive('\n').filter(|line| !line.contains("칸의 사실") || { seen += 1; seen <= count }).collect();
        std::fs::write(&mail, kept).unwrap();
    };
    keep(0);
    close();
    assert_eq!(handed(&lab), both);
    keep(1);
    close();
    assert_eq!(handed(&lab), both);
    let out = close();
    assert!(!out.contains("배운 점"), "{out}");
    assert_eq!(handed(&lab), both);
}

/// 배운 점을 맡아 새로 뜬 세션의 등록 출력은 문서의 저장소와 범위를 적는다.
#[test]
fn a_new_session_for_lessons_sees_the_repository() {
    let lab = SessionLab::new("docs-join");
    lab.module("order", &["a/**"], &[], "");
    let order = reviewed(&lab, &["칸의 사실"], "a/x.txt", &[]);
    lab.set_status(&order, Some("idle"));
    lab.shell(PM_SESSION, "pm session end developer-order --force").ok();
    finish_as_shown(&lab, &IDS);
    let joined = lab.join(&lab.launched());
    assert!(joined.contains("  맡은 파일 shop: a/** 와 공용 파일\n") && !joined.contains("맡은 파일 :"), "{joined}");
}

/// 문서를 올리지 못한 제출은 표시와 맡은 일을 두고, 이어진 뒤 다시 부르면 그 문서만 올린다. 끝낸 세션의 문서 표시는 남지 않는다.
#[test]
fn a_document_that_could_not_be_pushed_is_sent_again() {
    let lab = SessionLab::new("docs-offline");
    let doc = lab.module("order", &["a/**"], &[], "");
    let other = lab.module("web", &["web/**"], &[], "");
    let remote = lab.slots.tmp.0.join("home-remote.git");
    common::bare_remote(&lab.slots.tmp, &remote);
    let url = remote.display().to_string();
    for args in [&["remote", "add", "origin", &url][..], &["push", "-q", "-u", "origin", "main"]] {
        lab.slots.git(&lab.home, args);
    }
    let order = reviewed(&lab, &["칸의 사실"], "a/x.txt", &[]);
    finish_as_shown(&lab, &IDS);
    lab.shell(&order, "pm session inbox").ok();
    let path = lab.home.join(&doc);
    let text = std::fs::read_to_string(&path).unwrap() + "칸의 사실.\n";
    lab.edit(&order, &path, &text).ok();
    write(&lab.home.join(&other), &(std::fs::read_to_string(lab.home.join(&other)).unwrap() + "남의 글\n"));
    let away = lab.slots.tmp.0.join("away.git");
    std::fs::rename(&remote, &away).unwrap();
    lab.shell(&order, "pm session submit").exits(1);
    let id = lab.row("developer-order").id;
    assert_eq!((lab.records().home_editing, lab.row("developer-order").work.len()), (vec![(doc.clone(), id)], 1));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    std::fs::rename(&away, &remote).unwrap();
    lab.shell(&order, "pm session submit").ok();
    assert_eq!(lab.slots.git(&lab.home, &["show", "--format=", "--name-only", "origin/main"]).trim(), doc);
    assert!(lab.slots.git(&lab.home, &["status", "--porcelain"]).contains("web.md"));
    assert!(lab.records().home_editing.is_empty() && lab.row("developer-order").work.is_empty());

    // 문서를 고치던 세션을 끝내면 그 표시가 없어 다음 세션이 그 문서를 낼 수 있다.
    lab.edit(PM_SESSION, &path, &(text + "더.\n")).ok();
    lab.ticket("T-0003", "normal", "n/a");
    lab.cluster(&["T-0003"]);
    lab.commit_board("다음 묶음");
    lab.shell(PM_SESSION, "pm session assign developer-web T-0003 '글'").ok();
    let web = lab.launched();
    lab.join(&web);
    lab.edit(&web, &lab.home.join(&other), "---\ntitle: web\n---\n글\n").ok();
    assert_eq!(lab.records().home_editing.len(), 2);
    lab.shell(PM_SESSION, "pm session end developer-web --force").ok();
    assert_eq!(lab.records().home_editing, [(doc, lab.row("pm").id)]);
}

/// 역할 세션의 제출도 PM 홈 문서의 규칙을 지난다. 확정한 조사, 손으로 확정한 조사는 그 이름과 함께 멈추고, 되돌리면 쓰던 조사가 올라간다.
#[test]
fn a_role_submit_keeps_the_home_doc_rules() {
    let lab = SessionLab::new("docs-rules");
    let spike = |name: &str| format!(".project_manager/wiki/raw/spikes/{name}-2026-12-01.md");
    let (sealed, draft) = (spike("sealed"), spike("draft"));
    let (sealed_text, draft_text) = ("---\nstatus: sealed (2026-12-01)\n---\n\n# 확정\n", "---\nstatus: draft\n---\n\n# 쓰던 것\n");
    write(&lab.home.join(&sealed), sealed_text);
    write(&lab.home.join(&draft), draft_text);
    lab.add_remote();
    lab.open_pm();
    let architect = lab.assigned("architect", "T-0001");
    let round = lab.round("T-0001/01-architect.md");
    let head = std::fs::read_to_string(&round).unwrap().lines().next().unwrap().to_string();
    lab.edit(&architect, &round, &format!("{head}\n\n## 경계 실측\n- 봤다\n\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n")).ok();
    let edit = |rel: &str, text: &str| lab.edit(&architect, &lab.home.join(rel), text).ok();
    let remote = || lab.slots.git(&lab.home_remote(), &["rev-parse", "main"]);
    let at = remote();
    edit(&sealed, &format!("{sealed_text}고침\n"));
    edit(&draft, &format!("{draft_text}고침\n"));
    let shown = lab.shell(&architect, "pm session submit").exits(1);
    assert!(shown.contains(&format!("{sealed}: 확정한 조사는 고치지 않는다")) && !shown.contains(&draft), "{shown}");
    edit(&sealed, sealed_text);
    edit(&draft, sealed_text);
    let shown = lab.shell(&architect, "pm session submit").exits(1);
    assert!(shown.contains(&format!("{draft}: 조사는 명령으로 확정한다.")) && !shown.contains(&sealed), "{shown}");
    assert_eq!(remote(), at);
    edit(&draft, &format!("{draft_text}고침\n"));
    lab.shell(&architect, "pm session submit").ok();
    assert_eq!((lab.remote_text(&draft), lab.remote_text(&sealed)), (format!("{draft_text}고침\n"), sealed_text.to_string()));
}
