//! 역할 카드와 스킬이 빈 홈의 한 주기(AT-015) — `pm` 이 낸 명령만 실행해 초안 올리기부터 종결까지 간다.
//!
//! `<…>` 자리와 파일의 내용만 시험이 채운다. 출력에 나오지 않은 명령을 부르면 그 자리에서 실패한다.

use crate::session_review::{decide, finish_as_shown, fixed};
use crate::session_support::{shipped, write, Follower, SessionLab, CLUSTER, PM_SESSION};

/// 역할 카드, 시험 문서, 스킬을 비운다. 스킬 폴더 전체와 루트의 안내 글은 이 홈에 처음부터 없다.
fn emptied(lab: &SessionLab) {
    let cards = ["architect", "developer", "code-reviewer", "qa", "researcher"].map(|role| format!(".project_manager/wiki/roles/{role}.md"));
    let skills = ["pm-bootstrap", "pm-dev-delegate", "pm-qa"].map(|skill| format!(".claude/skills/{skill}/SKILL.md"));
    for rel in cards.into_iter().chain(skills).chain([".project_manager/wiki/testing.md".to_string()]) {
        write(&lab.home.join(rel), "");
    }
}

#[test]
fn printed_commands_alone_finish_a_cluster() {
    let lab = SessionLab::new("empty-home");
    emptied(&lab);
    lab.leave_one_draft();
    let claimed = lab.board().join("tickets/claimed");
    // 종결은 묶음을 통합 브랜치의 작업 트리에서 합친다.
    lab.open_integration();

    let pm = Follower::new(&lab);
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    let shown = pm.follow(PM_SESSION, &shown, "pm bootstrap --task");
    pm.follow(PM_SESSION, &shown, "pm board cluster new");
    let shown = lab.shell(PM_SESSION, "pm session").ok();

    // 구현. 초안을 올리고 잡는 명령은 따로 없다.
    let shown = pm.follow(PM_SESSION, &shown, "pm session assign developer T-0001");
    assert!(shown.contains("  티켓 T-0001 올리고 잡음\n"), "{shown}");
    let launched = lab.launches().pop().unwrap();
    let developer = launched.session.clone();
    let shown = pm.follow(&developer, launched.line(), "pm session join developer");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    pm.follow(&developer, &shown, "pm session submit T-0001");

    // 리뷰와 지적.
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    let shown = pm.follow(PM_SESSION, &shown, "pm session inbox");
    pm.follow(PM_SESSION, &shown, "pm session assign code-reviewer");
    let launched = lab.launches().pop().unwrap();
    let reviewer = launched.session.clone();
    let shown = pm.follow(&reviewer, launched.line(), "pm session join code-reviewer");
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
    let shown = pm.follow(&reviewer, &shown, "pm session submit");
    lab.compare_lessons(&reviewer);
    pm.follow(&reviewer, &shown, "pm session submit");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    let shown = pm.follow(PM_SESSION, &shown, "pm session inbox");
    let form = pm.follow(PM_SESSION, &shown, "pm delegate review disposition-template");
    decide(&lab, "T-0001", &form);

    // 수정과 다시 리뷰.
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("받아들인 지적 1건"), "{shown}");
    pm.follow(PM_SESSION, &shown, "pm session assign developer T-0001");
    let shown = lab.shell(&developer, "pm session").ok();
    let shown = pm.follow(&developer, &shown, "pm session inbox");
    let round = lab.round("T-0001/03-developer.md");
    let form = std::fs::read_to_string(&round).unwrap();
    lab.edit(&developer, &round, &fixed(&form)).ok();
    pm.follow(&developer, &shown, "pm session submit T-0001");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    pm.follow(PM_SESSION, &shown, "pm session assign code-reviewer");
    let shown = lab.shell(&reviewer, "pm session").ok();
    let shown = pm.follow(&reviewer, &shown, "pm session inbox");
    lab.write_review(&reviewer, "T-0001/04-code-reviewer.md", &[], &["F-001"]);
    let shown = pm.follow(&reviewer, &shown, "pm session submit");
    lab.compare_lessons(&reviewer);
    pm.follow(&reviewer, &shown, "pm session submit");

    // 종결. 완료 조건의 칸은 PM 이 티켓에서 채운다.
    let ticket = claimed.join("T-0001-x.md");
    let text = std::fs::read_to_string(&ticket).unwrap();
    std::fs::write(&ticket, text.replace("- [ ] 구현", "- [x] 구현")).unwrap();
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("리뷰가 끝났고 남은 지적이 없음"), "{shown}");
    pm.follow(PM_SESSION, &shown, "pm finish --cluster");
    assert!(lab.board().join("tickets/done/T-0001-x.md").exists(), "{}", lab.slots.leases());
    assert_eq!(pm.called.borrow().len(), 20, "{:?}", pm.called.borrow());
}

/// PM 혼자 티켓을 만들어 고치고 내고 합친다. 다른 세션을 띄우지 않는다.
#[test]
fn a_pm_alone_finishes_a_ticket_from_printed_commands() {
    let lab = SessionLab::new("empty-alone");
    emptied(&lab);
    lab.leave_one_draft();
    std::fs::remove_file(lab.board().join("tickets/draft/T-0001-x.md")).unwrap();
    write(&lab.board().join("tickets/_template.md"), &shipped(".project_manager/wiki/tickets/_template.md"));
    lab.commit_board("빈 board");
    lab.unprotect();
    let pm = Follower::new(&lab);
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    let shown = pm.follow(PM_SESSION, &shown, "pm bootstrap --task");
    assert!(!shown.contains("skills"), "{shown}");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    pm.run(PM_SESSION, &shown, "pm board new", &[("<경로,…>", "a/x.txt")]).ok();
    let drafts: Vec<_> = std::fs::read_dir(lab.board().join("tickets/draft")).unwrap().flatten().map(|entry| entry.path()).filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("T-")).collect();
    let [draft] = drafts.as_slice() else { panic!("{drafts:?}") };
    let id = draft.file_name().unwrap().to_string_lossy().splitn(3, '-').take(2).collect::<Vec<_>>().join("-");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains(&format!("{id} 의 빈 절")), "{shown}");
    let text = std::fs::read_to_string(draft).unwrap();
    let (head, _) = text.split_once("## 목표").unwrap();
    lab.edit(PM_SESSION, draft, &format!("{head}## 목표\n쿠폰 칸을 더한다.\n\n## 인터페이스\n- 칸 하나\n\n## 결정\n- 없음\n\n## 완료 조건 (Definition of Done)\n- [ ] 구현\n\n## 참고\n- 없음\n")).ok();

    let shown = lab.shell(PM_SESSION, "pm session").ok();
    pm.follow(PM_SESSION, &shown, "pm board cluster new");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    if shown.contains("난이도 정하기") {
        pm.run(PM_SESSION, &shown, "pm board tier", &[("<normal|hard>", "normal")]).ok();
    }
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    let line = shown.lines().find(|line| line.trim_start().starts_with("직접 고치기")).unwrap_or_else(|| panic!("{shown}")).to_string();
    let steps: Vec<&str> = line.split('`').skip(1).step_by(2).collect();
    let (submit, before) = steps.split_last().unwrap();
    for step in before {
        pm.follow(PM_SESSION, &line, step);
    }
    lab.edit(PM_SESSION, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    let out = pm.follow(PM_SESSION, &line, submit);
    assert!(out.contains("의 묶음 브랜치라 리뷰와 종결에 든다"), "{out}");

    let ticket = lab.board().join(format!("tickets/claimed/{}", draft.file_name().unwrap().to_string_lossy()));
    let body = std::fs::read_to_string(&ticket).unwrap().replace("- [ ] 구현", "- [x] 구현");
    lab.edit(PM_SESSION, &ticket, &body).ok();
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    let out = pm.follow(PM_SESSION, &shown, "pm finish --cluster");
    assert!(out.contains("를 origin/main 에 올렸다"), "{out}");
    assert_eq!(lab.slots.git(&lab.shop_remote(), &["show", "main:a/x.txt"]), "쿠폰\n");
    let log = lab.read(".project_manager/wiki/log/current.md");
    assert!(log.contains("리뷰 없음(PM 이 직접 했다)") && log.contains("쿠폰 칸이 정산에 필요하다"), "{log}");
    assert!(lab.launches().is_empty(), "다른 세션을 띄우지 않는다");
}

/// agy 세션도 첫 글과 출력의 명령만으로 제출까지 간다.
#[test]
fn an_agy_session_submits_from_printed_commands() {
    let lab = SessionLab::of("agy", "empty-agy");
    emptied(&lab);
    let pm = Follower::new(&lab);
    lab.open_pm();
    lab.shell(lab.pm_session, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
    let developer = lab.launched();
    let shown = pm.follow(&developer, &pm_core::session_rules::first_line("developer", "main"), "pm session join developer");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    pm.follow(&developer, &shown, "pm session submit T-0001");
    assert_eq!(lab.files_of("HEAD"), ["a/x.txt"]);
}

/// 규칙을 어긴 자리마다 거절 글이 할 일을 알려 주고, 그 글의 명령만으로 배운 점을 문서에 반영하는 데까지 간다.
#[test]
fn refusals_alone_lead_through_modules_and_lessons() {
    let lab = SessionLab::new("empty-modules");
    emptied(&lab);
    let test = "git grep --no-index -q ok -- a/x.txt";
    let doc = lab.module("order", &["a/**"], &[], test);
    lab.module("web", &["web/**"], &[], "");
    lab.cluster(&["T-0001"]);
    lab.commit_board("티켓 하나");
    let pm = Follower::new(&lab);
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    pm.follow(PM_SESSION, &shown, "pm bootstrap --task");
    let shown = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    assert!(shown.contains("`developer-order` 에게 맡길 수 있다"), "{shown}");
    lab.shell(PM_SESSION, "pm session end developer --force").ok();
    lab.shell(PM_SESSION, "pm session assign developer-order T-0001 '쿠폰 칸을 더한다'").ok();
    let launched = lab.launches().pop().unwrap();
    let developer = launched.session.clone();
    let shown = pm.follow(&developer, launched.line(), "pm session join developer-order");

    // 남의 모듈 파일을 막는 글의 명령으로 묻는다.
    let refused = lab.edit(&developer, &lab.slot().join("web/x.ts"), "x\n").denial();
    let asked = refused.split('`').nth(1).unwrap().replace("<부탁>", "web/x.ts 도 고쳐야 한다");
    lab.set_status(PM_SESSION, Some("busy"));
    lab.shell(&developer, &asked).ok();
    assert!(lab.shell(PM_SESSION, "pm session inbox").ok().contains("web/x.ts 도 고쳐야 한다"));

    // 시험 실패, 배운 점이 빠진 라운드.
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "깨짐\n").ok();
    let round = lab.round("T-0001/01-developer.md");
    let form = std::fs::read_to_string(&round).unwrap();
    lab.edit(&developer, &round, &form.replace("\n## 배운 점", "\n한 일\n\n## 배운 점")).ok();
    let text = lab.shell(&developer, "pm session submit T-0001").exits(1);
    assert!(text.contains("배운 점"), "{text}");
    lab.fill_round_with(&developer, "T-0001/01-developer.md", "한 일", &["칸은 빈 글을 받지 않는다"]);
    let text = lab.shell(&developer, "pm session submit T-0001").exits(1);
    assert!(text.contains("시험이 실패해 커밋하지 않았다.") && lab.slot_commits().is_empty(), "{text}");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "ok\n").ok();
    pm.follow(&developer, &shown, "pm session submit T-0001");

    // 리뷰어는 판정을 낼 때까지 구현 라운드를 열지 못하고, 거절 글의 명령으로 내면 이어서 본다.
    lab.shell(PM_SESSION, "pm session inbox").ok();
    let reviewer = lab.assigned_review(CLUSTER);
    let refused = lab.shell(&reviewer, &format!("cat {}", round.display())).denial();
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &[], &[]);
    let shown = pm.follow(&reviewer, &refused, "pm session submit");
    assert!(shown.contains("칸은 빈 글을 받지 않는다"), "{shown}");
    lab.compare_lessons(&reviewer);
    pm.follow(&reviewer, &shown, "pm session submit");
    lab.shell(PM_SESSION, "pm session inbox").ok();
    let out = finish_as_shown(&lab, &["T-0001"]);
    assert!(out.contains(&format!("배운 점 반영을 맡김: developer-order ← {doc} (1건")), "{out}");

    let shown = lab.shell(&developer, "pm session").ok();
    let shown = pm.follow(&developer, &shown, "pm session inbox");
    let path = lab.home.join(&doc);
    let before = std::fs::read_to_string(&path).unwrap();
    lab.edit(&developer, &path, &format!("{before}빈 글은 받지 않는다.\n")).ok();
    assert!(pm.follow(&developer, &shown, "pm session submit").contains(&format!("제출: {doc} → pm")));
}

/// 역할 카드가 빈 홈에서 일을 맡아 등록한 세션.
fn assigned(harness: &str, tag: &str) -> (SessionLab, String) {
    let lab = SessionLab::of(harness, &format!("empty-{tag}-{harness}"));
    write(&lab.home.join(".project_manager/wiki/roles/developer.md"), "");
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    (lab, session)
}

/// 압축한 세션은 그 뒤에 받은 글의 명령만으로 낸다.
#[test]
fn text_after_compaction_leads_to_the_submit() {
    for harness in ["claude", "codex", "opencode"] {
        let (lab, session) = assigned(harness, "compact");
        lab.shell(lab.pm_session, "pm session send developer '빈 칸도 본다'").ok();
        let at_once = lab.compact(&session);
        let shown = if at_once.is_empty() { lab.next_text(&session) } else { at_once };
        let role = Follower::new(&lab);
        role.follow(&session, &shown, "pm session inbox");
        assert!(role.follow(&session, &shown, "pm session submit T-0001").contains("제출: T-0001 → pm"));
    }
}

/// 넘겨받은 세션은 등록의 출력만으로 이어서 낸다. 나누지 못한 PM 은 거절 글의 명령으로 맡긴다.
#[test]
fn handover_and_fork_refusals_name_the_next_command() {
    let (lab, session) = assigned("claude", "handover");
    lab.set_status(&session, Some("busy"));
    let pm = Follower::new(&lab);
    let refused = lab.shell(PM_SESSION, "pm session assign developer T-0002 '글' --fork").exits(1);
    pm.follow(PM_SESSION, &refused, "pm session assign developer T-0002");
    lab.shell(&session, "pm session inbox").ok();
    lab.fill_round(&session, "T-0002/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit T-0002").ok();
    lab.edit(&session, &lab.slot().join("a/x.txt"), "더 고침\n").ok();

    lab.set_status(&session, Some("idle"));
    lab.shell(PM_SESSION, "pm board tier T-0001 hard").ok();
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '이어서'").ok();
    let launched = lab.launches().pop().unwrap();
    let shown = pm.follow(&launched.session, launched.line(), "pm session join developer-hard");
    assert!(shown.contains("고치던 파일: a/x.txt"), "{shown}");
    assert!(pm.follow(&launched.session, &shown, "pm session submit T-0001").contains("제출: T-0001 → pm"));
    assert_eq!(lab.files_of("HEAD"), ["a/x.txt"]);
}
