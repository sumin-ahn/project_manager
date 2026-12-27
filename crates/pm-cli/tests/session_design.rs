//! 맡기기의 앞 단계와 설계(AT-011). 초안을 한 명령으로 올리고 잡고 작업 폴더를 바꿔 맡기기, 설계와 설계 리뷰와 구현의 차례, 조사.

use crate::session_review::{decide, fixed, unresolved};
use crate::session_support::{write, SessionLab, BRANCH, PM_SESSION, SLOT};
use std::path::PathBuf;

const ANSWERED: &str = "## 경계 실측\n- 봤다\n\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n";

fn claimed(lab: &SessionLab, id: &str) -> PathBuf {
    lab.board().join(format!("tickets/claimed/{id}-x.md"))
}

/// 잡은 티켓을 초안이나 열린 티켓으로 되돌린다.
fn put_back(lab: &SessionLab, id: &str, status: &str, change: impl Fn(String) -> String) -> PathBuf {
    let text = std::fs::read_to_string(claimed(lab, id)).unwrap();
    let text = text.replace("status: claimed", &format!("status: {status}")).replace(&format!("claimed_by: t@t/{}", crate::session_support::TASK), "claimed_by: null").replace("claimed_at: '2026-12-01T00:00:00+00:00'", "claimed_at: null");
    let path = lab.board().join(format!("tickets/{status}/{id}-x.md"));
    write(&path, &change(text));
    std::fs::remove_file(claimed(lab, id)).unwrap();
    path
}

/// 묶음 브랜치를 어느 슬롯도 들지 않게 다른 작업 브랜치로 바꾼다.
fn leave_branch(lab: &SessionLab, branch: &str) {
    lab.slots.git(&lab.slot(), &["switch", "-q", "-c", branch, "main"]);
}

fn branch(lab: &SessionLab) -> String {
    lab.slots.git(&lab.slot(), &["branch", "--show-current"]).trim().to_string()
}

/// 명령이 종료 1 이고 board, 대여 기록, 슬롯이 그대로이며 세션을 띄우지 않는다.
fn refused(lab: &SessionLab, command: &str, hints: &[&str]) {
    let state = || (lab.slots.git(&lab.board(), &["status", "--porcelain"]), lab.slots.board_commits(), lab.slots.leases(), branch(lab), lab.launches().len());
    let before = state();
    let text = lab.shell(PM_SESSION, command).exits(1);
    for hint in hints {
        assert!(text.contains(hint), "{command}\n바란 글: {hint}\n{text}");
    }
    assert_eq!(state(), before, "{command}");
}

/// 설계 라운드를 채워 낸다.
fn design(lab: &SessionLab, session: &str, round: &str) {
    let path = lab.round(round);
    let head = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
    assert_eq!(lab.edit(session, &path, &format!("{head}\n\n{ANSWERED}")).denied, None);
    let out = lab.shell(session, "pm session submit").ok();
    assert!(out.starts_with("제출: T-0001 → pm"), "{out}");
    assert!(lab.mails().last().unwrap().text.starts_with("설계 제출"), "{:?}", lab.mails());
}

/// 초안 하나를 올리고, 잡고, 묶음 브랜치로 작업 폴더를 바꿔, 라운드까지 커밋 하나로 맡긴다.
#[test]
fn a_draft_is_assigned_with_one_command() {
    let lab = SessionLab::new("design-draft");
    lab.open_pm();
    put_back(&lab, "T-0001", "draft", |text| text);
    put_back(&lab, "T-0002", "open", |text| text);
    lab.commit_board("초안과 열린 티켓");
    leave_branch(&lab, "task/idle");
    let commits = lab.slots.board_commits();
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0001 T-0002 '쿠폰 칸을 더한다'").ok();
    assert!(out.contains("  티켓 T-0001 올리고 잡음\n  티켓 T-0002 잡음\n"), "{out}");
    assert!(out.contains(&format!("  슬롯 {SLOT} (묶음 C-coupon, 브랜치를 {BRANCH} 로 바꿈)")), "{out}");
    assert_eq!(branch(&lab), BRANCH);
    assert_eq!(lab.slots.board_commits(), commits + 1, "올리기, 잡기, 라운드가 커밋 하나다");
    let ticket = std::fs::read_to_string(claimed(&lab, "T-0001")).unwrap();
    let tip = lab.slots.git(&lab.slot(), &["rev-parse", "HEAD"]);
    assert!(ticket.contains("status: claimed") && ticket.contains(tip.trim()) && !ticket.contains("claimed_by: null"), "{ticket}");
    assert!(!lab.board().join("tickets/draft/T-0001-x.md").exists() && claimed(&lab, "T-0002").exists());
    assert_eq!(lab.row("developer").work.len(), 2);
}

/// 걸린 것이 있으면 한 번에 모두 말하고 board, 슬롯, 대여 기록을 바꾸지 않는다.
#[test]
fn refused_preparations_change_nothing() {
    let lab = SessionLab::new("design-refused");
    lab.open_pm();
    let draft = put_back(&lab, "T-0001", "draft", |text| text.replace("쿠폰 칸을 더한다.\n", "무엇을 만들 / 바꿀 / 검증할지 1~3 문장.\n").replace("touches: [a/x.txt]", "touches: []").replace("depends_on: []", "depends_on: [T-0002]"));
    lab.commit_board("빈 초안");
    leave_branch(&lab, "task/idle");
    refused(&lab, "pm session assign developer T-0001 '글'", &["T-0001 의 본문을 채운다", "touches 가 비어 있다. 고칠 파일이 없으면 none 을 적는다", "T-0002"]);
    let filled = std::fs::read_to_string(&draft).unwrap().replace("무엇을 만들 / 바꿀 / 검증할지 1~3 문장.", "쿠폰 칸을 더한다.").replace("touches: []", "touches: [a/x.txt]");
    write(&draft, &filled);
    lab.commit_board("채운 초안");
    refused(&lab, "pm session assign developer T-0001 '글'", &["T-0002"]);

    // 열린 묶음의 통합 브랜치를 든 슬롯은 바꾸지 않는다.
    write(&draft, &filled.replace("depends_on: [T-0002]", "depends_on: []"));
    lab.commit_board("선행 티켓 없음");
    lab.slots.git(&lab.slot(), &["switch", "-q", "main"]);
    refused(&lab, "pm session assign developer T-0001 '글'", &[&format!("{SLOT}: 열린 묶음의 통합 브랜치 main 를 들고 있다"), "`pm config alloc shop --task main`"]);
    // 커밋하지 않은 변경이 있는 슬롯도 바꾸지 않는다.
    lab.slots.git(&lab.slot(), &["switch", "-q", "task/idle"]);
    write(&lab.slot().join("a/x.txt"), "남은 것\n");
    refused(&lab, "pm session assign developer T-0001 '글'", &["커밋하지 않은 변경이 있다 (a/x.txt)"]);
    refused(&lab, "pm session assign qa T-0001 --design '글'", &["`--design` 은 developer 와 code-reviewer 에만 준다"]);
}

/// 다른 묶음의 브랜치를 들지 않은 슬롯이 번호와 상관없이 먼저다.
#[test]
fn a_slot_without_another_cluster_is_chosen_first() {
    let lab = SessionLab::new("design-slots");
    lab.pm(None, &["config", "worktree", "add", "shop", "--user-ack", "shop"]).ok();
    lab.pm(None, &["config", "alloc", "shop", "--task", "main"]).ok();
    lab.open_pm();
    let second = lab.slots.slot("work/shop_2");
    lab.slots.git(&second, &["switch", "-q", "-c", "task/free", "main"]);
    leave_branch(&lab, "task/other");
    write(&lab.board().join("tickets/clusters/C-other.md"), "---\nid: C-other\ntickets: []\nbase_branch: main\nbranch: task/other\nstatus: open\n---\n");
    lab.commit_board("다른 묶음");
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    assert!(out.contains("  슬롯 work/shop_2 (묶음 C-coupon"), "{out}");
    assert_eq!(branch(&lab), "task/other");
}

/// 설계가 필요한 티켓을 출력이 말하는 명령으로 설계, 설계 리뷰, 구현까지 간다. 설계 리뷰는 한 번 내면 끝난다.
#[test]
fn a_required_design_is_written_and_reviewed_before_the_work() {
    let lab = SessionLab::new("design-required");
    lab.cluster(&["T-0001"]);
    lab.ticket("T-0001", "normal", "required");
    std::fs::remove_file(claimed(&lab, "T-0002")).unwrap();
    lab.commit_board("설계가 필요한 티켓");
    lab.open_pm();
    refused(&lab, "pm session assign developer T-0001 '글'", &["T-0001 에 설계 라운드가 없다 (design: required). 먼저 맡긴다: `pm session assign architect T-0001 '<글>'`"]);
    assert!(lab.shell(PM_SESSION, "pm session").ok().contains("설계 맡기기      T-0001 (design: required): `pm session assign architect T-0001 '<글>'`"));

    let architect = lab.assigned("architect", "T-0001");
    // 빈 양식과 코드를 고친 설계는 내지 못한다.
    assert!(lab.shell(&architect, "pm session submit").exits(1).contains("T-0001: "));
    lab.edit(&architect, &lab.slot().join("a/x.txt"), "고침\n").denial();
    let path = lab.round("T-0001/01-architect.md");
    let head = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
    lab.edit(&architect, &path, &format!("{head}\n\n## 경계 실측\n- 봤다\n")).ok();
    assert!(lab.shell(&architect, "pm session submit").exits(1).contains("무엇이 통과하면 끝인가"));
    lab.edit(&architect, &path, &format!("{head}\n\n{ANSWERED}")).ok();
    lab.shell(&architect, "pm session submit").ok();

    refused(&lab, "pm session assign developer T-0001 '글'", &["T-0001 의 설계(01-architect.md)를 아직 리뷰하지 않았다: `pm session assign code-reviewer T-0001 --design '<글>'`"]);
    let next = lab.shell(PM_SESSION, "pm session").ok();
    assert!(next.contains("설계 리뷰 맡기기 T-0001: `pm session assign code-reviewer T-0001 --design '<글>'`"), "{next}");
    let out = lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '설계를 본다'").ok();
    let waiting = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").exits(1);
    assert!(waiting.contains("T-0001 는 code-reviewer 가 리뷰 하는 중이다") && !waiting.contains("--design"), "하는 중인 리뷰를 또 맡기라고 하지 않는다: {waiting}");
    assert!(out.starts_with("맡김: code-reviewer ← T-0001 (설계 리뷰, 티켓 1건, "), "{out}");
    let reviewer = lab.launched();
    let joined = lab.join(&reviewer);
    assert!(joined.contains("  설계: ") && joined.contains("01-architect.md") && !joined.contains("  범위: "), "{joined}");
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
    let out = lab.shell(&reviewer, "pm session submit").ok();
    assert!(out.starts_with("판정: 반려, 필수 지적 1건\n제출: T-0001 → pm"), "{out}");
    assert!(lab.row("code-reviewer").work.is_empty());

    // 받아들인 지적이 있으면 설계를 다시 낸다.
    let form = lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok();
    decide(&lab, "T-0001", &form);
    refused(&lab, "pm session assign developer T-0001 '글'", &["T-0001 의 리뷰(02-code-reviewer.md)에서 받아들인 설계 지적이 남아 있다. 설계를 다시 맡긴다: `pm session assign architect T-0001 '<글>'`"]);
    lab.shell(PM_SESSION, "pm session assign architect T-0001 '고친다'").ok();
    lab.shell(&architect, "pm session inbox").ok();
    design(&lab, &architect, "T-0001/03-architect.md");
    refused(&lab, "pm session assign developer T-0001 '글'", &["T-0001 의 설계(03-architect.md)를 아직 리뷰하지 않았다"]);
    lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '다시 본다'").ok();
    lab.shell(&reviewer, "pm session inbox").ok();
    lab.write_review(&reviewer, "T-0001/04-code-reviewer.md", &[], &["F-001"]);
    lab.shell(&reviewer, "pm session submit").ok();
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0001 '구현한다'").ok();
    assert!(out.contains("05-developer.md"), "{out}");
}

/// 설계가 필요한 티켓 하나를 설계까지 낸다. PM 과 architect 가 열려 있다.
fn designed(tag: &str) -> (SessionLab, String) {
    let lab = SessionLab::new(tag);
    lab.cluster(&["T-0001"]);
    lab.ticket("T-0001", "normal", "required");
    std::fs::remove_file(claimed(&lab, "T-0002")).unwrap();
    lab.commit_board("설계가 필요한 티켓");
    lab.open_pm();
    let architect = lab.assigned("architect", "T-0001");
    design(&lab, &architect, "T-0001/01-architect.md");
    (lab, architect)
}

/// 설계 리뷰에서 지적을 낸 Reviewer 도 구현은 처음 보므로 전체를 본다. 고친 설계를 다시 볼 때와 고친 구현을 다시 볼 때는 고친 자리만 보라는 양식이다.
#[test]
fn a_design_reviewer_sees_the_whole_first_implementation() {
    const FOCUS: &str = "신규 탐색은 그 fix diff로 제한하고";
    let (lab, architect) = designed("design-first-code");
    let form = |round: &str| std::fs::read_to_string(lab.round(round)).unwrap();
    let decided = || {
        decide(&lab, "T-0001", &lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok());
        lab.commit_board("받아들임");
    };
    lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '설계를 본다'").ok();
    let reviewer = lab.launched();
    lab.join(&reviewer);
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
    lab.shell(&reviewer, "pm session submit").ok();
    decided();
    lab.shell(PM_SESSION, "pm session assign architect T-0001 '고친다'").ok();
    lab.shell(&architect, "pm session inbox").ok();
    design(&lab, &architect, "T-0001/03-architect.md");
    lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '다시 본다'").ok();
    lab.shell(&reviewer, "pm session inbox").ok();
    assert!(form("T-0001/04-code-reviewer.md").contains(FOCUS) && form("T-0001/04-code-reviewer.md").contains("F-001"));
    lab.write_review(&reviewer, "T-0001/04-code-reviewer.md", &[], &["F-001"]);
    lab.shell(&reviewer, "pm session submit").ok();

    let developer = lab.assigned("developer", "T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/05-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();
    lab.shell(PM_SESSION, "pm session assign code-reviewer C-coupon '구현을 본다'").ok();
    lab.shell(&reviewer, "pm session inbox").ok();
    let first = form("T-0001/06-code-reviewer.md");
    assert!(!first.contains(FOCUS) && first.contains("F-001"), "{first}");
    lab.write_review(&reviewer, "T-0001/06-code-reviewer.md", &["F-002"], &["F-001"]);
    lab.submit_review(&reviewer);
    decided();

    lab.shell(PM_SESSION, "pm session assign developer T-0001 '고친다'").ok();
    lab.shell(&developer, "pm session inbox").ok();
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "고친 쿠폰\n").ok();
    lab.edit(&developer, &lab.round("T-0001/07-developer.md"), &fixed(&form("T-0001/07-developer.md"))).ok();
    lab.shell(&developer, "pm session submit").ok();
    lab.shell(PM_SESSION, "pm session assign code-reviewer C-coupon '고친 것을 본다'").ok();
    lab.shell(&reviewer, "pm session inbox").ok();
    let again = form("T-0001/08-code-reviewer.md");
    assert!(again.contains(FOCUS) && again.contains("F-002"), "{again}");
}

/// 지적이 없는 설계 리뷰는 판정할 것이 없고, 바로 구현을 맡긴다.
#[test]
fn a_clean_design_review_leads_to_the_work() {
    let (lab, _) = designed("design-clean");
    lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '설계를 본다'").ok();
    let reviewer = lab.launched();
    lab.join(&reviewer);
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &[], &[]);
    lab.shell(&reviewer, "pm session submit").ok();
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("구현 맡기기      T-0001 (tier: normal)") && !shown.contains("지적 정하기"), "{shown}");
    let refused = lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").exits(1);
    assert!(refused.contains("리뷰 라운드 02 에는 판정할 새 지적이 없다"), "{refused}");
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0001 '구현한다'").ok();
    assert!(out.contains("03-developer.md"), "{out}");
}

/// 정하지 않은 설계 지적이 있거나, 고친 설계의 리뷰가 풀리지 않았다고 하면 구현을 맡기지 못한다.
#[test]
fn an_unsolved_design_finding_keeps_the_work_waiting() {
    let (lab, architect) = designed("design-unsolved");
    let assign = "pm session assign developer T-0001 '글'";
    lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '설계를 본다'").ok();
    let reviewer = lab.launched();
    lab.join(&reviewer);
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
    lab.shell(&reviewer, "pm session submit").ok();
    refused(&lab, assign, &["F-001"]);
    assert!(lab.shell(PM_SESSION, "pm session").ok().contains("지적 정하기"));
    decide(&lab, "T-0001", &lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok());
    lab.commit_board("받아들임");

    lab.shell(PM_SESSION, "pm session assign architect T-0001 '고친다'").ok();
    lab.shell(&architect, "pm session inbox").ok();
    design(&lab, &architect, "T-0001/03-architect.md");
    lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '다시 본다'").ok();
    lab.shell(&reviewer, "pm session inbox").ok();
    unresolved(&lab, &reviewer, "T-0001/04-code-reviewer.md", "F-001");
    lab.shell(&reviewer, "pm session submit").ok();
    refused(&lab, assign, &["T-0001 의 리뷰(04-code-reviewer.md)에서 받아들인 설계 지적이 남아 있다. 설계를 다시 맡긴다"]);

    lab.shell(PM_SESSION, "pm session assign architect T-0001 '다시 고친다'").ok();
    lab.shell(&architect, "pm session inbox").ok();
    design(&lab, &architect, "T-0001/05-architect.md");
    refused(&lab, assign, &["T-0001 의 설계(05-architect.md)를 아직 리뷰하지 않았다"]);
    lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '다시 본다'").ok();
    lab.shell(&reviewer, "pm session inbox").ok();
    lab.write_review(&reviewer, "T-0001/06-code-reviewer.md", &[], &["F-001"]);
    lab.shell(&reviewer, "pm session submit").ok();
    lab.shell(PM_SESSION, assign).ok();
}

/// 설계가 필요 없던 티켓도 리뷰에서 설계 지적을 받아들이면 설계를 다시 맡긴다. 구현하는 세션이 그 설계를 할 수 있다.
#[test]
fn an_accepted_design_finding_reopens_the_design() {
    let lab = SessionLab::new("design-reopen");
    lab.cluster(&["T-0001"]);
    lab.commit_board("티켓 하나");
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();
    let reviewer = lab.assigned_review("C-coupon");
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
    let path = lab.round("T-0001/02-code-reviewer.md");
    let text = std::fs::read_to_string(&path).unwrap().replace("\"design_change\": false", "\"design_change\": true");
    lab.edit(&reviewer, &path, &text).ok();
    lab.submit_review(&reviewer);
    let form = lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok();
    decide(&lab, "T-0001", &form);
    refused(&lab, "pm session assign developer T-0001 '글'", &["받아들인 설계 지적이 남아 있다"]);
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0001 --design '설계를 고친다'").ok();
    assert!(out.contains("03-architect.md") && out.contains("(설계, 티켓 1건"), "{out}");
    lab.shell(&developer, "pm session inbox").ok();
    // 설계 일에서 고친 코드는 내지 못한다. 되돌리면 낸다.
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "먼저 고침\n").ok();
    let path = lab.round("T-0001/03-architect.md");
    let head = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
    lab.edit(&developer, &path, &format!("{head}\n\n{ANSWERED}")).ok();
    let text = lab.shell(&developer, "pm session submit").exits(1);
    assert!(text.contains("설계만 맡았는데 고친 파일이 있다: a/x.txt"), "{text}");
    write(&lab.slot().join("a/x.txt"), "쿠폰\n");
    design(&lab, &developer, "T-0001/03-architect.md");
    refused(&lab, "pm session assign code-reviewer C-coupon '글'", &["T-0001 의 설계(03-architect.md)를 아직 리뷰하지 않았다: `pm session assign code-reviewer T-0001 --design "]);
}

/// 조사는 초안에도 맡기고 슬롯과 티켓을 건드리지 않는다. 내면 지켜보는 프로세스가 그 세션을 끝낸다.
#[test]
fn a_researcher_ends_after_its_round() {
    let mut lab = SessionLab::new("design-research");
    lab.open_pm();
    let draft = put_back(&lab, "T-0001", "draft", |text| text.replace("touches: [a/x.txt]", "touches: []"));
    lab.commit_board("초안");
    let before = std::fs::read_to_string(&draft).unwrap();
    let session = lab.assigned("researcher", "T-0001");
    let row = lab.row("researcher");
    assert_eq!((row.work[0].slot.as_ref(), row.work[0].role.as_str()), (None, "researcher"));
    assert!(lab.shell(&session, "pm session submit").exits(1).contains("T-0001"));
    let path = lab.round("T-0001/01-researcher.md");
    let head = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
    lab.edit(&session, &path, &format!("{head}\n\n쿠폰 규격은 셋이다.\n")).ok();
    let out = lab.shell(&session, "pm session submit").ok();
    assert!(out.starts_with("제출: T-0001 → pm"), "{out}");
    assert!(lab.mails().last().unwrap().text.starts_with("조사 제출"), "{:?}", lab.mails());
    assert_eq!(std::fs::read_to_string(&draft).unwrap(), before);
    lab.set_status(&session, Some("idle"));
    lab.allow_watchers();
    lab.pm(None, &["session", "watch", &row.id.to_string()]).ok();
    assert!(lab.records().by_id(row.id).is_none(), "{}", lab.slots.leases());
    assert_eq!(lab.harness_calls("answered", "stop"), 1);
}
