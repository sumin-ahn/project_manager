//! 제출을 거치지 않은 커밋 찾기. 실제 git 의 재배치, 이름 바꾸기, 이진, 손 커밋과 손으로 합친 커밋(AT-013).

use crate::session_rig::{write, SessionRig};
use pm_core::session_rules::{with_submit_record, SubmitRecord};
use pm_infra::git::RealGit;
use pm_infra::submitted_commits::{loose_commits, submitted_of, Submitted};
use std::path::PathBuf;

const BASE: &str = "main";
const BRANCH: &str = "task/loose";

struct Rig {
    rig: SessionRig,
    slot: PathBuf,
    /// 제출 기록 줄이 든 라운드의 글.
    round: String,
}

impl Rig {
    fn new(tag: &str) -> Rig {
        let rig = SessionRig::new(tag);
        let slot = rig.slot();
        write(&slot.join("long.txt"), &(1..=40).map(|n| format!("{n} 줄\n")).collect::<String>());
        write(&slot.join("name.txt"), "이름을 바꿀 파일\n");
        std::fs::write(slot.join("bin.dat"), [0u8, 159, 146, 150]).unwrap();
        rig.git(&slot, &["checkout", "-q", "-B", BASE]);
        rig.git(&slot, &["add", "-A"]);
        rig.git(&slot, &["commit", "-q", "-m", "바탕"]);
        rig.git(&slot, &["checkout", "-q", "-B", BRANCH]);
        Rig { rig, slot, round: "## 구현 보충 (developer · 2026-12-01)\n\n한 일\n".into() }
    }

    fn commit(&self, message: &str) -> String {
        self.rig.git(&self.slot, &["add", "-A"]);
        self.rig.git(&self.slot, &["commit", "-q", "--allow-empty", "-m", message]);
        self.rig.git(&self.slot, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// 커밋하고 라운드에 제출 기록을 적는다.
    fn submit(&mut self, message: &str) {
        let sha = self.commit(message);
        let patch = self.rig.with_ctx(|ctx| RealGit::new(ctx.env).unwrap().patch_id(&self.slot, &sha).unwrap());
        let record = SubmitRecord {
            submitted: "2026-12-01T00:00:00+09:00".into(),
            by: "developer".into(),
            harness: "claude".into(),
            model: None,
            commits: vec![(sha, patch)],
            tests: Vec::new(),
            pm: "x".into(),
            extra: Vec::new(),
        };
        self.round = with_submit_record(&self.round, &record);
    }

    /// 통합 브랜치에 커밋 하나를 더하고 묶음 브랜치를 그 위로 재배치한다.
    fn rebase_over(&self, path: &str, text: &str) {
        self.rig.git(&self.slot, &["checkout", "-q", BASE]);
        write(&self.slot.join(path), text);
        self.commit("통합 브랜치의 커밋");
        self.rig.git(&self.slot, &["checkout", "-q", BRANCH]);
        self.rig.git(&self.slot, &["rebase", "-q", BASE]);
    }

    fn submitted(&self) -> Submitted {
        submitted_of([self.round.as_str()].into_iter())
    }

    fn loose(&self) -> Vec<String> {
        self.rig.with_ctx(|ctx| loose_commits(ctx, &self.slot, BASE, BRANCH, &self.submitted()).unwrap()).into_iter().map(|commit| commit.subject).collect()
    }
}

/// 제출한 커밋은 재배치로 번호와 둘레의 줄이 바뀌어도 목록에 들지 않는다. 이름 바꾸기와 이진 파일도 같다.
#[test]
fn rebased_submissions_are_still_submitted() {
    let mut rig = Rig::new("loose-rebase");
    let text = |third: &str, twentieth: &str| (1..=40).map(|n| match n { 3 => format!("{third}\n"), 20 => format!("{twentieth}\n"), n => format!("{n} 줄\n") }).collect::<String>();
    write(&rig.slot.join("long.txt"), &text("3 줄", "고친 줄"));
    rig.submit("가운데 줄");
    std::fs::rename(rig.slot.join("name.txt"), rig.slot.join("새이름.txt")).unwrap();
    rig.submit("이름 바꾸기");
    std::fs::write(rig.slot.join("bin.dat"), [0u8, 1, 2, 3, 255]).unwrap();
    rig.submit("이진");
    let before = rig.rig.git(&rig.slot, &["rev-parse", BRANCH]);
    assert_eq!(rig.loose(), Vec::<String>::new());
    // 고친 줄 바로 앞의 둘레 줄을 바꾼다.
    let near = (1..=40).map(|n| if n == 17 { "둘레가 바뀐 줄\n".to_string() } else { format!("{n} 줄\n") }).collect::<String>();
    rig.rebase_over("long.txt", &near);
    assert_ne!(rig.rig.git(&rig.slot, &["rev-parse", BRANCH]), before);
    assert_eq!(rig.loose(), Vec::<String>::new());
}

/// 손으로 한 커밋과, 고침이 든 합친 커밋은 오래된 것부터 목록에 든다. 바뀐 것이 없는 커밋과 저절로 합친 커밋은 들지 않는다.
#[test]
fn hand_made_commits_are_listed_oldest_first() {
    let mut rig = Rig::new("loose-hand");
    write(&rig.slot.join("a.txt"), "하나\n");
    rig.commit("손 커밋");
    rig.commit("빈 커밋");
    write(&rig.slot.join("b.txt"), "둘\n");
    rig.submit("제출");
    rig.rig.git(&rig.slot, &["checkout", "-q", "-b", "side", BASE]);
    write(&rig.slot.join("c.txt"), "셋\n");
    rig.commit("옆 브랜치");
    rig.rig.git(&rig.slot, &["checkout", "-q", BRANCH]);
    rig.rig.git(&rig.slot, &["merge", "-q", "--no-ff", "-m", "손으로 합침", "side"]);
    // git 이 저절로 합친 커밋은 스스로 더한 것이 없다.
    assert_eq!(rig.loose(), ["손 커밋", "옆 브랜치"]);
    rig.rig.git(&rig.slot, &["checkout", "-q", "side"]);
    write(&rig.slot.join("d.txt"), "넷\n");
    rig.commit("옆 둘");
    rig.rig.git(&rig.slot, &["checkout", "-q", BRANCH]);
    rig.rig.git(&rig.slot, &["merge", "-q", "--no-ff", "--no-commit", "side"]);
    write(&rig.slot.join("e.txt"), "합치며 더함\n");
    rig.commit("고치며 합침");
    let found = rig.loose();
    assert_eq!((found.len(), found.last().map(String::as_str)), (4, Some("고치며 합침")));
}
