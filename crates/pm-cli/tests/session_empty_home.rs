//! 역할 카드와 스킬이 빈 홈의 한 주기(AT-015) — `pm` 이 낸 명령만 실행해 초안 올리기부터 종결까지 간다.
//!
//! `<…>` 자리와 파일의 내용만 시험이 채운다. 출력에 나오지 않은 명령을 부르면 그 자리에서 실패한다.

use crate::session_review::{decide, finish_as_shown, fixed};
use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION};
use std::cell::RefCell;

/// 엔진이 비워 두는 자리와 시험이 넣는 값.
const FILLED: [(&str, &str); 3] = [("<글>", "쿠폰 칸을 더한다"), ("<묶음 이름>", CLUSTER), ("<task>", "main")];

/// 출력에 든 명령만 부르는 세션들.
struct Follower<'a> {
    lab: &'a SessionLab,
    called: RefCell<Vec<String>>,
}

impl Follower<'_> {
    /// `shown` 에서 `start` 로 시작하는 첫 명령을 그대로 부른다.
    fn follow(&self, session: &str, shown: &str, start: &str) -> String {
        let command = shown
            .split('`')
            .skip(1)
            .step_by(2)
            .find(|command| command.starts_with(start))
            .unwrap_or_else(|| panic!("출력에 `{start}` 가 없다. 부른 명령 {:?}\n{shown}", self.called.borrow()));
        let command = FILLED.iter().fold(command.to_string(), |command, (blank, value)| command.replace(blank, value));
        assert!(!command.contains('<'), "채우지 않은 자리: {command}");
        self.called.borrow_mut().push(command.clone());
        self.lab.shell(session, &command).ok()
    }
}

/// 역할 카드와 스킬을 비운다. 스킬 폴더 전체와 루트의 안내 글은 이 홈에 처음부터 없다.
fn emptied(lab: &SessionLab) {
    for rel in [".project_manager/wiki/roles/developer.md", ".project_manager/wiki/roles/code-reviewer.md", ".claude/skills/pm-bootstrap/SKILL.md", ".claude/skills/pm-dev-delegate/SKILL.md"] {
        write(&lab.home.join(rel), "");
    }
}

#[test]
fn printed_commands_alone_finish_a_cluster() {
    let lab = SessionLab::new("empty-home");
    emptied(&lab);
    // 초안 하나만 있는 board.
    let claimed = lab.board().join("tickets/claimed");
    let draft = std::fs::read_to_string(claimed.join("T-0001-x.md")).unwrap();
    let draft: String = draft
        .lines()
        .filter(|line| !line.starts_with("cluster:"))
        .map(|line| match line.split(':').next() {
            Some("status") => "status: draft\n".to_string(),
            Some("claimed_by" | "claimed_at") => format!("{}: null\n", line.split(':').next().unwrap()),
            _ => format!("{line}\n"),
        })
        .collect();
    write(&lab.board().join("tickets/draft/T-0001-x.md"), &draft);
    for path in [claimed.join("T-0001-x.md"), claimed.join("T-0002-x.md"), lab.board().join(format!("tickets/clusters/{CLUSTER}.md"))] {
        std::fs::remove_file(path).unwrap();
    }
    lab.commit_board("비운 board");
    // 종결은 묶음을 통합 브랜치의 작업 트리에서 합친다.
    let integration = lab.slots.tmp.0.join("integration").display().to_string();
    lab.slots.git(&lab.slot(), &["worktree", "add", "-q", &integration, "main"]);

    let pm = Follower { lab: &lab, called: RefCell::default() };
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    let shown = pm.follow(PM_SESSION, &shown, "pm bootstrap --task");
    pm.follow(PM_SESSION, &shown, "pm board cluster new");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    pm.follow(PM_SESSION, &shown, "pm board promote T-0001");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    pm.follow(PM_SESSION, &shown, "pm board claim T-0001");

    // 구현.
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    pm.follow(PM_SESSION, &shown, "pm session assign developer T-0001");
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
    assert_eq!(pm.called.borrow().len(), 22, "{:?}", pm.called.borrow());
}

/// agy 세션도 첫 글과 출력의 명령만으로 제출까지 간다.
#[test]
fn an_agy_session_submits_from_printed_commands() {
    let lab = SessionLab::of("agy", "empty-agy");
    emptied(&lab);
    let pm = Follower { lab: &lab, called: RefCell::default() };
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
    let pm = Follower { lab: &lab, called: RefCell::default() };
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
        let role = Follower { lab: &lab, called: RefCell::default() };
        role.follow(&session, &shown, "pm session inbox");
        assert!(role.follow(&session, &shown, "pm session submit T-0001").contains("제출: T-0001 → pm"));
    }
}

/// 넘겨받은 세션은 등록의 출력만으로 이어서 낸다. 나누지 못한 PM 은 거절 글의 명령으로 맡긴다.
#[test]
fn handover_and_fork_refusals_name_the_next_command() {
    let (lab, session) = assigned("claude", "handover");
    lab.set_status(&session, Some("busy"));
    let pm = Follower { lab: &lab, called: RefCell::default() };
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
