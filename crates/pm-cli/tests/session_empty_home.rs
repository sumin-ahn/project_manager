//! 역할 카드와 스킬이 빈 홈의 한 주기(AT-015) — `pm` 이 낸 명령만 실행해 초안 올리기부터 종결까지 간다.
//!
//! `<…>` 자리와 파일의 내용만 시험이 채운다. 출력에 나오지 않은 명령을 부르면 그 자리에서 실패한다.

use crate::session_review::{decide, fixed};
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

#[test]
fn printed_commands_alone_finish_a_cluster() {
    let lab = SessionLab::new("empty-home");
    for rel in [".project_manager/wiki/roles/developer.md", ".project_manager/wiki/roles/code-reviewer.md", ".claude/skills/pm-bootstrap/SKILL.md", ".claude/skills/pm-dev-delegate/SKILL.md"] {
        write(&lab.home.join(rel), "");
    }
    // 올리지 않은 초안 하나만 있는 board.
    let claimed = lab.board().join("tickets/claimed");
    let draft = std::fs::read_to_string(claimed.join("T-0001-x.md")).unwrap();
    let draft: String = draft
        .lines()
        .filter(|line| !line.starts_with("cluster:"))
        .map(|line| match line.split(':').next() {
            Some("status") => "status: open\n".to_string(),
            Some("claimed_by" | "claimed_at") => format!("{}: null\n", line.split(':').next().unwrap()),
            _ => format!("{line}\n"),
        })
        .collect();
    write(&lab.board().join(".gitignore"), "tickets/.drafts/\n");
    write(&lab.board().join("tickets/.drafts/T-0001-x.md"), &draft);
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
    pm.follow(&reviewer, &shown, "pm session submit T-0001");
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
    pm.follow(&reviewer, &shown, "pm session submit T-0001");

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
