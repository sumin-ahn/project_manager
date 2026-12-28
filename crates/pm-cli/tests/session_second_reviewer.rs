//! 둘째 Reviewer(T-1200, AT-013, AT-014) — 다른 하네스의 세션이 같은 묶음을 나란히 보고, 둘 다 끝나고 두 쪽의 지적이 모두 풀려야 종결한다.

use crate::common::saved::Stage;
use crate::session_full_test::Rig;
use crate::session_review::{decide, decide_as, finish_as_shown, fixed, unresolved};
use crate::session_support::{object, text, write, SessionLab, CLUSTER, PM_SESSION, SLOT};
use pm_core::session_rules::{review_stage, submit_records, with_submit_record, ReviewStage, SubmitRecord};
use pm_infra::test_copy::copy_path;
use std::path::PathBuf;

const FIRST: &str = "code-reviewer";
const SECOND: &str = "code-reviewer#2";
const BY_CODEX: &str = " --harness codex --model gpt-5.5-review";
/// 구현 라운드에만 있는 글.
const SECRET: &str = "구현자만 아는 설명";

/// 티켓 하나의 구현을 낸 홈과 두 Reviewer.
struct Pair {
    lab: SessionLab,
    developer: String,
    first: String,
    second: String,
}

fn round_of(ordinal: u32, role: &str) -> String {
    format!("T-0001/{ordinal:02}-{role}.md")
}

fn review_of(ordinal: u32) -> String {
    round_of(ordinal, FIRST)
}

impl Pair {
    /// 두 리뷰가 함께 열려 있다. 첫째는 02, 둘째(Codex)는 03 라운드다.
    fn open(tag: &str) -> Pair {
        static STAGE: Stage<[String; 3]> = Stage::new();
        Pair::staged(&STAGE, tag, || {
            let mut pair = Pair::open_alone(tag);
            pair.second = pair.again();
            pair
        })
    }

    /// 첫째의 리뷰(02)만 열려 있다.
    fn open_alone(tag: &str) -> Pair {
        static STAGE: Stage<[String; 3]> = Stage::new();
        Pair::staged(&STAGE, tag, || {
            let lab = SessionLab::one_ticket("claude", tag);
            let developer = lab.assigned("developer", "T-0001");
            lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
            lab.fill_round_with(&developer, &round_of(1, "developer"), SECRET, &["첫째 사실"]);
            lab.shell(&developer, "pm session submit").ok();
            let mut pair = Pair { lab, developer, first: String::new(), second: String::new() };
            pair.first = pair.lab.assigned_review(CLUSTER);
            pair
        })
    }

    /// 첫째만 보고 낸 지적 F-001 을 PM 이 받아들였다.
    fn accepted_alone(tag: &str) -> Pair {
        static STAGE: Stage<[String; 3]> = Stage::new();
        Pair::staged(&STAGE, tag, || {
            let pair = Pair::open_alone(tag);
            pair.review(&pair.first, 2, &["F-001"], &[]);
            pair.accept(2);
            pair
        })
    }

    /// 첫째는 F-001 을, 둘째는 F-002 를 냈다.
    fn both_rejected(tag: &str) -> Pair {
        static STAGE: Stage<[String; 3]> = Stage::new();
        Pair::staged(&STAGE, tag, || {
            let pair = Pair::open(tag);
            pair.review(&pair.first, 2, &["F-001"], &[]);
            pair.review(&pair.second, 3, &["F-002"], &[]);
            pair
        })
    }

    /// 세션들의 번호까지 이어받는 사본.
    fn staged(stage: &Stage<[String; 3]>, tag: &str, build: impl FnOnce() -> Pair) -> Pair {
        let build = || {
            let Pair { lab, developer, first, second } = build();
            (lab, [developer, first, second])
        };
        let (lab, [developer, first, second]) = SessionLab::staged(stage, "claude", tag, build);
        Pair { lab, developer, first, second }
    }

    fn assign_both(&self) -> (String, String) {
        (self.lab.assigned_review(CLUSTER), self.again())
    }

    /// 둘째에게 맡긴다.
    fn again(&self) -> String {
        self.lab.assigned_review_to(SECOND, CLUSTER, if self.second.is_empty() { BY_CODEX } else { "" })
    }

    fn pm(&self, command: &str) -> String {
        self.lab.shell(PM_SESSION, command).ok()
    }

    fn refused(&self, command: &str) -> String {
        self.lab.shell(PM_SESSION, command).exits(1)
    }

    fn review(&self, session: &str, ordinal: u32, findings: &[&str], resolved: &[&str]) {
        self.lab.write_review(session, &review_of(ordinal), findings, resolved);
        self.lab.submit_review(session);
    }

    fn form(&self, ordinal: u32) -> String {
        self.pm(&format!("pm board review disposition-template --ticket T-0001 --ordinal {ordinal}"))
    }

    fn accept(&self, ordinal: u32) {
        decide(&self.lab, "T-0001", &self.form(ordinal));
    }

    fn text(&self, round: &str) -> String {
        std::fs::read_to_string(self.lab.round(round)).unwrap()
    }

    /// 받아들인 지적을 고쳐 낸다. 그 라운드의 글이다.
    fn fix(&self, ordinal: u32) -> String {
        self.fix_expecting(ordinal, "git version")
    }

    /// 확인 명령(`git --version`)의 바라는 출력을 `expected` 로 적는다.
    fn fix_expecting(&self, ordinal: u32, expected: &str) -> String {
        self.fix_written(ordinal, |text| text.replace("\"git version\"", &format!("\"{expected}\"")))
    }

    fn fix_written(&self, ordinal: u32, change: impl Fn(String) -> String) -> String {
        self.pm("pm session assign developer T-0001 '지적을 고친다'");
        self.lab.shell(&self.developer, "pm session inbox").ok();
        let (rel, form) = (round_of(ordinal, "developer"), self.text(&round_of(ordinal, "developer")));
        self.lab.edit(&self.developer, &self.lab.round(&rel), &change(fixed(&form))).ok();
        self.lab.shell(&self.developer, "pm session submit").ok();
        form
    }

    /// 완료 조건을 채우고 부른 종결이 거절된 글. 티켓은 그대로다.
    fn not_closed(&self) -> String {
        let path = self.lab.board().join("tickets/claimed/T-0001-x.md");
        let ticket = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, ticket.replace("- [ ] 구현", "- [x] 구현")).unwrap();
        let refused = self.refused(&format!("pm finish --cluster {CLUSTER} --task main --why '쿠폰 칸이 필요하다'"));
        assert!(path.exists() && refused.contains("종결할 수 없다. 아직 아무것도 바꾸지 않았다"), "{refused}");
        refused
    }

    fn copy(&self) -> PathBuf {
        copy_path(&self.lab.engine_home(), SLOT)
    }
}

/// 다른 하네스의 둘째는 첫째와 나란히 열리고, 자기 라운드만 쓰고, 첫째가 끝난 뒤에도 구현자의 설명을 판정 전에 보지 못한다. 같은 이름과 구현은 더 맡기지 못한다.
#[test]
fn another_harness_launches_the_second_reviewer() {
    let pair = Pair::open("second-launch");
    let lab = &pair.lab;
    let rows = [FIRST, SECOND].map(|name| lab.row(name));
    assert_eq!(rows.each_ref().map(|row| (row.harness.as_str(), row.task.as_str(), row.work[0].round.as_deref())), [("claude", "", Some("T-0001/02-code-reviewer.md")), ("codex", "", Some("T-0001/03-code-reviewer.md"))]);
    for name in [FIRST, SECOND] {
        let refused = pair.refused(&format!("pm session assign {name} {CLUSTER} '또 본다'"));
        assert!(refused.contains(&format!("{CLUSTER} 는 {name} 가 리뷰 하는 중이다")), "{refused}");
    }
    assert!(pair.refused("pm session assign developer T-0001 '더'").contains("의 리뷰를 code-reviewer 가 하는 중이다"));
    assert!(pair.refused("pm session assign code-reviewer#3 C-coupon '글' --harness codex").contains("--model"));
    let own = |session: &str, ordinal| lab.edit(session, &lab.round(&review_of(ordinal)), "## 리뷰\n").denied;
    assert!(own(&pair.second, 2).unwrap().contains("가 맡은 것이 아니거나") && own(&pair.first, 3).unwrap().contains("가 맡은 것이 아니거나"));

    pair.review(&pair.first, 2, &["F-001"], &[]);
    assert!(pair.text(&review_of(2)).contains("## 배운 점 대조"));
    let hidden = |shown: String| assert!(!shown.contains(SECRET) && !shown.contains("첫째 사실"), "{shown}");
    hidden(lab.shell(&pair.second, "pm session join code-reviewer#2").ok());
    hidden(lab.shell(&pair.second, "pm board show T-0001").ok());
    let read = object(&[("command", text(&format!("cat {}", lab.round(&round_of(1, "developer")).display())))]);
    assert!(lab.blocked(&pair.second, "Bash", read, false).unwrap().contains("판정을 낸 뒤에 연다"));
    lab.write_review(&pair.second, &review_of(3), &[], &[]);
    let verdict = lab.shell(&pair.second, "pm session submit").ok();
    assert!(verdict.contains("판정을 남겼다") && verdict.contains(SECRET), "둘째도 두 번에 나눠 낸다: {verdict}");
    lab.compare_lessons(&pair.second);
    lab.shell(&pair.second, "pm session submit").ok();
    let by = |ordinal| submit_records(&pair.text(&review_of(ordinal))).pop().unwrap();
    assert_eq!([2, 3].map(|ordinal| (by(ordinal).by, by(ordinal).harness)), [(FIRST.to_string(), "claude".to_string()), (SECOND.to_string(), "codex".to_string())]);
}

/// 한 쪽의 반려는 다른 쪽의 통과로 덮이지 않는다. 낸 차례는 상관없고, 정하지 않은 지적이나 풀리지 않은 지적이 있으면 닫지 않는다.
#[test]
fn both_reviews_must_be_settled() {
    // (반려를 내는 라운드, 통과를 내는 라운드)
    for (tag, rejects, passes) in [("second-first-rejects", 2, 3), ("second-second-rejects", 3, 2)] {
        let pair = Pair::open(tag);
        let of = |ordinal: u32| if ordinal == 2 { &pair.first } else { &pair.second };
        pair.review(of(rejects), rejects, &["F-001"], &[]);
        assert!(pair.not_closed().contains("의 일이 끝나지 않았다"));
        pair.review(of(passes), passes, &[], &[]);
        let refused = pair.not_closed();
        assert!(refused.contains(&format!("- 지적 정하기: T-0001 의 0{rejects}-code-reviewer.md: `")), "{refused}");
        assert!(pair.refused("pm session assign developer T-0001 '글'").contains("F-001"), "정하지 않은 지적이 있으면 구현도 맡기지 않는다");
        let shown = pair.pm("pm session");
        let command = format!("pm board review disposition-template --ticket T-0001 --ordinal {rejects}");
        assert!(shown.contains(&format!("지적 정하기      T-0001 의 0{rejects}-code-reviewer.md: `{command}`")) && shown.matches("지적 정하기").count() == 1 && !shown.contains("pm finish"), "{shown}");
        pair.accept(rejects);
        pair.not_closed();
        assert!(pair.pm("pm session").contains("구현 맡기기"));
        pair.fix(4);
        // 고친 뒤의 확인은 어느 쪽이 해도 된다.
        pair.lab.assigned_review(CLUSTER);
        pair.review(&pair.first, 5, &[], &["F-001"]);
        finish_as_shown(&pair.lab, &["T-0001"]);
    }
}

/// 두 쪽이 모두 반려하면 저마다 정하고, 하나만 정한 채로는 닫지도 고치지도 못한다. PM 이 모두 받아들이지 않으면 고칠 것 없이 닫는다.
#[test]
fn every_review_is_decided_on_its_own() {
    let pair = Pair::both_rejected("second-both-reject");
    let shown = pair.pm("pm session");
    assert!([2, 3].iter().all(|ordinal| shown.contains(&format!("--ticket T-0001 --ordinal {ordinal}`"))), "{shown}");
    reject(&pair, 2);
    assert!(pair.not_closed().contains("- 지적 정하기: T-0001 의 03-code-reviewer.md: `"));
    let shown = pair.pm("pm session");
    assert!(!shown.contains("--ordinal 2`") && shown.contains("지적 정하기"), "{shown}");
    reject(&pair, 3);
    finish_as_shown(&pair.lab, &["T-0001"]);
}

fn reject(pair: &Pair, ordinal: u32) {
    let path = pair.lab.board().join("tickets/claimed/T-0001-x.md");
    pair.accept(ordinal);
    let ticket = std::fs::read_to_string(&path).unwrap();
    let at = ticket.rfind("\"accepted\"").unwrap();
    let judged = ticket[at..].replacen("\"accepted\"", "\"rejected\"", 1).replacen("\"scope\":\"a/x.txt\"", "\"scope\":\"\"", 1);
    std::fs::write(&path, format!("{}{judged}", &ticket[..at])).unwrap();
}

/// 고친 뒤의 양식은 두 리뷰의 지적을 함께 싣는다. 두 쪽의 확인이 다르면 풀리지 않은 것이라 닫지 않고, 다시 고쳐 본 뒤에 닫는다.
#[test]
fn the_next_review_confirms_both() {
    let pair = Pair::both_rejected("second-confirm");
    pair.accept(2);
    pair.accept(3);
    let form = pair.fix(4);
    assert!(form.contains("F-001") && form.contains("F-002"), "{form}");

    pair.assign_both();
    for ordinal in [5, 6] {
        let form = pair.text(&review_of(ordinal));
        assert!(["F-001", "F-002"].iter().all(|id| form.replace(' ', "").contains(&format!("{{\"id\":\"{id}\",\"status\":"))), "{form}");
    }
    // 첫째는 F-001 이 풀리지 않았다고 하고 F-002 를 적지 않는다. 둘째는 둘 다 풀렸다고 한다.
    unresolved(&pair.lab, &pair.first, &review_of(5), "F-001");
    pair.lab.submit_review(&pair.first);
    pair.review(&pair.second, 6, &[], &["F-001", "F-002"]);
    let refused = pair.not_closed();
    assert!(refused.contains("- 구현 맡기기: T-0001 (받아들인 지적 1건): `pm session assign developer T-0001 "), "{refused}");
    assert!(!pair.lab.mails().iter().any(|mail| mail.text.contains("두 번 이어 풀리지 않았다")), "한 번 고친 것이다");
    let form = pair.fix(7);
    assert!(form.contains("F-001") && !form.contains("F-002"), "{form}");
    pair.again();
    pair.review(&pair.second, 8, &[], &["F-001"]);
    finish_as_shown(&pair.lab, &["T-0001"]);
}

/// 고친 뒤에 처음 맡은 둘째는 변경 전체를 본다. 확인할 지적의 줄은 있고, 고친 자리만 보라는 말은 없다. 다시 보는 첫째의 양식에는 있다.
#[test]
fn a_late_second_reviewer_looks_at_everything() {
    const FOCUS: &str = "신규 탐색은 그 fix diff로 제한하고";
    let mut pair = Pair::accepted_alone("second-late");
    pair.fix(3);
    pair.lab.assigned_review(CLUSTER);
    let form = pair.text(&review_of(4));
    assert!(form.contains(FOCUS) && form.contains("F-001"), "{form}");
    pair.review(&pair.first, 4, &[], &["F-001"]);
    pair.second = pair.again();
    let form = pair.text(&review_of(5));
    assert!(!form.contains(FOCUS) && form.contains("F-001") && form.contains("같은 ID 를 양쪽에 실으면"), "{form}");
}

/// 확인 명령의 결과가 티켓에 적힌 뒤에 받은 리뷰도 읽힌다. 다 풀렸으면 할 일이 종결을 보이고 닫힌다. 확인 명령만 통과하고 리뷰가 풀리지 않았다고 하면 닫지 않는다.
#[test]
fn a_review_after_the_recorded_check_is_read() {
    static STAGE: Stage<[String; 3]> = Stage::new();
    for (tag, solved) in [("second-after-check", true), ("second-after-check-open", false)] {
        let pair = Pair::staged(&STAGE, tag, || {
            let pair = Pair::open(tag);
            pair.review(&pair.first, 2, &["F-001"], &[]);
            pair.review(&pair.second, 3, &[], &[]);
            pair.accept(2);
            pair
        });
        // 확인 명령이 `solved` 면 실패하고, 아니면 통과한다. 어느 쪽이든 티켓에 04 의 확인이 적힌다.
        pair.fix_expecting(4, if solved { "없는 글" } else { "git version" });
        let resolve = pair.lab.shell(PM_SESSION, &format!("pm board review resolve --cluster {CLUSTER} --task main")).run.unwrap();
        assert_eq!(resolve.code, i32::from(solved), "{}{}", resolve.out, resolve.err);
        let ticket = std::fs::read_to_string(pair.lab.board().join("tickets/claimed/T-0001-x.md")).unwrap();
        assert!(ticket.contains("```pm-review-confirmation-v1"), "{ticket}");
        let next = if solved {
            pair.fix(5);
            6
        } else {
            5
        };
        pair.lab.assigned_review(CLUSTER);
        if solved {
            pair.review(&pair.first, next, &[], &["F-001"]);
            finish_as_shown(&pair.lab, &["T-0001"]);
        } else {
            unresolved(&pair.lab, &pair.first, &review_of(next), "F-001");
            pair.lab.submit_review(&pair.first);
            assert!(pair.not_closed().contains("- 구현 맡기기: T-0001 (받아들인 지적 1건): `"));
            let shown = pair.pm("pm session");
            assert!(shown.contains("구현 맡기기") && !shown.contains("판정을 읽을 수 없다"), "{shown}");
            assert!(pair.fix(6).contains("F-001"), "한 번 고친 것이라 설계로 되돌리지 않는다");
        }
    }
}

/// 종결이 막히고, 보인 명령으로 맡은 `name` 의 세션이 `ordinal` 의 글을 그대로 이어 낸다.
fn continue_left(pair: &Pair, name: &str, ordinal: u32) {
    let (rel, written) = (review_of(ordinal), pair.text(&review_of(ordinal)));
    let shown = format!("- 리뷰 맡기기: {CLUSTER}. T-0001 의 {} 를 내지 않음: `pm session assign {name} {CLUSTER} '<글>'`", rel.trim_start_matches("T-0001/"));
    let refused = pair.not_closed();
    assert!(refused.contains(&shown), "{refused}");
    let session = pair.lab.assigned_review_to(name, CLUSTER, "");
    assert_eq!((pair.lab.row(name).work[0].round.as_deref(), pair.text(&rel)), (Some(rel.as_str()), written));
    pair.lab.shell(&session, "pm session submit").ok();
    if review_stage(&submit_records(&pair.text(&rel))) == ReviewStage::Verdict {
        pair.lab.compare_lessons(&session);
        pair.lab.shell(&session, "pm session submit").ok();
    }
}

/// 거둔 리뷰는 다른 쪽을 건드리지 않고, 빈 라운드든 쓰다 만 라운드든 판정과 구현 맡기기를 막지 않는다. 글을 적은 것은 고쳐 낸 뒤에도 종결을 막고, 이어 낸
/// 지적을 정하고 확인해야 닫힌다.
#[test]
fn a_withdrawn_review_does_not_stop_the_fix() {
    for written in [false, true] {
        let pair = Pair::open(if written { "second-drop-written" } else { "second-drop-blank" });
        if written {
            pair.lab.write_review(&pair.second, &review_of(3), &["F-002"], &[]);
        }
        assert!(pair.pm("pm session end code-reviewer#2 --force").contains("끝냄: code-reviewer#2"));
        assert_eq!(pair.lab.row(FIRST).work.len(), 1);
        pair.review(&pair.first, 2, &["F-001"], &[]);
        assert!(pair.pm("pm session").contains("disposition-template --ticket T-0001`"), "낸 리뷰가 하나뿐이다");
        pair.accept(2);
        pair.fix(4);
        if written {
            continue_left(&pair, SECOND, 3);
            pair.accept(3);
        }
        pair.lab.assigned_review(CLUSTER);
        let form = pair.text(&review_of(5));
        assert!(form.contains("F-001") && form.contains("\"id\":\"F-002\",\"status") == written && !form.contains("F-NNN\",\"status"), "{form}");
        pair.review(&pair.first, 5, &[], if written { &["F-001", "F-002"] } else { &["F-001"] });
        finish_as_shown(&pair.lab, &["T-0001"]);
    }

    // 첫째를 거두어도 둘째는 이어지고, 첫째를 다시 맡기면 자기 라운드(02)를 이어 쓴다.
    let pair = Pair::open("second-drop-first");
    pair.pm("pm session end code-reviewer --force");
    pair.review(&pair.second, 3, &[], &[]);
    let first = pair.lab.assigned_review(CLUSTER);
    assert_eq!(pair.lab.row(FIRST).work[0].round.as_deref(), Some("T-0001/02-code-reviewer.md"));
    assert!(!pair.lab.round(&review_of(4)).exists());
    pair.review(&first, 2, &["F-001"], &[]);
    assert!(pair.not_closed().contains("- 지적 정하기: T-0001 의 02-code-reviewer.md: `"), "순번이 앞인 반려도 남는다");
}

/// 리뷰를 한 번 낸 티켓을 고쳐 낸 뒤, 다음 리뷰가 반려를 적고 거두어져도 이어 맡기는 명령이 나온다.
#[test]
fn the_next_review_left_unsent_goes_on() {
    let pair = Pair::accepted_alone("second-next-left");
    pair.fix(3);
    let again = pair.lab.assigned_review(CLUSTER);
    pair.lab.write_review(&again, &review_of(4), &["F-002"], &["F-001"]);
    pair.pm("pm session end code-reviewer --force");
    continue_left(&pair, FIRST, 4);
    pair.accept(4);
    pair.fix(5);
    pair.lab.assigned_review(CLUSTER);
    pair.review(&pair.lab.row(FIRST).session, 6, &[], &["F-002"]);
    finish_as_shown(&pair.lab, &["T-0001"]);
}

/// 앞 지적을 풀렸다고 한 리뷰의 새 지적을 PM 이 모두 물리치면 닫힌다. 앞 지적을 적지 않은 통과면 닫히지 않고, 보인 명령으로 다시 본 리뷰가 풀렸다고 해야
/// 닫힌다.
#[test]
fn a_fixed_finding_needs_one_confirming_review() {
    // 리뷰어만 확인할 수 있는 고침이다. 명령으로 되면 종결이 돌려 확인한다.
    let by_reviewer = |text: String| {
        let changed = text
            .replace(r#""machine_verifiable":true,"command":"git --version""#, r#""machine_verifiable":false,"command":"""#)
            .replace(r#""before":"빈 칸을 받는다","reason":"""#, r#""before":"","reason":"design-judgment""#);
        assert_ne!(changed, text);
        changed
    };
    static STAGE: Stage<[String; 3]> = Stage::new();
    let fixed = |tag| Pair::staged(&STAGE, tag, || {
        let pair = Pair::accepted_alone(tag);
        pair.fix_written(3, by_reviewer);
        pair.lab.assigned_review(CLUSTER);
        pair
    });
    let pair = fixed("second-all-rejected");
    pair.review(&pair.lab.row(FIRST).session, 4, &["F-002"], &["F-001"]);
    decide_as(&pair.lab, "T-0001", &pair.form(4), "rejected");
    finish_as_shown(&pair.lab, &["T-0001"]);

    let pair = fixed("second-silent-pass");
    pair.review(&pair.lab.row(FIRST).session, 4, &[], &[]);
    let refused = pair.not_closed();
    assert!(refused.contains(&format!("- 리뷰 맡기기: {CLUSTER}. T-0001 의 고친 지적 F-001 를 확인한 리뷰가 없음: `pm session assign code-reviewer {CLUSTER} '<글>'`")), "{refused}");
    pair.lab.assigned_review(CLUSTER);
    assert!(pair.text(&review_of(5)).contains("\"id\":\"F-001\",\"status"), "{}", pair.text(&review_of(5)));
    // 같은 변경을 다시 보는 리뷰는 한 번에 낸다.
    let again = pair.lab.row(FIRST).session;
    pair.lab.write_review(&again, &review_of(5), &[], &["F-001"]);
    pair.lab.shell(&again, "pm session submit").ok();
    finish_as_shown(&pair.lab, &["T-0001"]);
}

/// PM 이 직접 고치는 티켓에서 첫 리뷰가 반려를 적고 거두어지면 난이도를 바꾸지 않고 리뷰를 이어 맡긴다. 지적은 PM 이 고쳐 내고 다시 리뷰한다.
#[test]
fn a_review_of_a_direct_ticket_goes_on() {
    let lab = SessionLab::new("second-direct");
    lab.ticket("T-0001", "pm-direct", "n/a");
    lab.cluster(&["T-0001"]);
    lab.commit_board("PM 이 고치는 티켓");
    lab.open_pm();
    lab.edit(PM_SESSION, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.shell(PM_SESSION, "pm session submit T-0001 'PM 이 고침'").ok();
    let first = lab.assigned_review(CLUSTER);
    lab.write_review(&first, &review_of(1), &["F-001"], &[]);
    let pair = Pair { lab, developer: String::new(), first, second: String::new() };
    pair.pm("pm session end code-reviewer --force");
    continue_left(&pair, FIRST, 1);
    pair.accept(1);
    let refused = pair.not_closed();
    assert!(refused.contains("고친 것을 낸다: `pm session submit T-0001 '<글>'`") && !refused.contains("pm board tier"), "{refused}");
    pair.lab.edit(PM_SESSION, &pair.lab.slot().join("a/x.txt"), "고친 쿠폰\n").ok();
    pair.pm("pm session submit T-0001 '지적을 고침'");
    // 그 지적을 적지 않은 통과로는 닫히지 않고, 다음 양식에도 그 지적이 나온다.
    for (ordinal, resolved) in [(2, &[][..]), (3, &["F-001"])] {
        let again = pair.lab.assigned_review(CLUSTER);
        assert!(pair.text(&review_of(ordinal)).contains("\"id\":\"F-001\",\"status"), "{}", pair.text(&review_of(ordinal)));
        pair.lab.write_review(&again, &review_of(ordinal), &[], resolved);
        pair.lab.shell(&again, "pm session submit").ok();
        if resolved.is_empty() {
            let refused = pair.not_closed();
            assert!(refused.contains("- 리뷰 맡기기: C-coupon. T-0001 는 pm-direct 인데") && refused.contains("로 낸 뒤: `pm session assign code-reviewer C-coupon '<글>'`"), "{refused}");
        }
    }
    finish_as_shown(&pair.lab, &["T-0001"]);
}

/// 판정까지 낸 리뷰를 다른 세션이 이어받지 않는다. 이어받으면 판정 없이 구현자의 설명을 본다. 낸 세션이 다시 맡아 끝낼 때까지 종결하지 않는다.
#[test]
fn a_verdict_stays_with_its_reviewer() {
    let pair = Pair::open("second-verdict");
    pair.lab.write_review(&pair.first, &review_of(2), &["F-001"], &[]);
    pair.lab.shell(&pair.first, "pm session submit").ok();
    pair.pm("pm session end code-reviewer --force");
    pair.lab.assigned_review_to("code-reviewer#3", CLUSTER, "");
    assert_eq!(pair.lab.row("code-reviewer#3").work[0].round.as_deref(), Some("T-0001/04-code-reviewer.md"));
    pair.pm("pm session end code-reviewer#3 --force");
    pair.review(&pair.second, 3, &[], &[]);
    // 커밋하지 않은 작업 파일에 끝났다는 기록 줄이 있어도 믿지 않는다.
    let verdict = pair.text(&review_of(2));
    let forged = SubmitRecord { extra: Vec::new(), ..submit_records(&verdict).pop().unwrap() };
    for text in [with_submit_record(&verdict, &forged), verdict] {
        std::fs::write(pair.lab.round(&review_of(2)), text).unwrap();
        let refused = pair.not_closed();
        assert!(refused.contains(&format!("- 리뷰 맡기기: {CLUSTER}. code-reviewer 가 판정까지만 냄: `pm session assign code-reviewer {CLUSTER} '<글>'`")), "{refused}");
    }
    let first = pair.lab.assigned_review(CLUSTER);
    assert_eq!(pair.lab.row(FIRST).work[0].round.as_deref(), Some("T-0001/02-code-reviewer.md"));
    pair.lab.compare_lessons(&first);
    pair.lab.shell(&first, "pm session submit").ok();
    assert!(pair.not_closed().contains("- 지적 정하기: T-0001 의 02-code-reviewer.md: `"));
}

/// 겹친 번호는 같은 라운드에서 다시 매겨 낸다. 옆 세션이 쓰는 중인 틀린 글과 겹친 번호는 막지 않는다. 같은 변경을 본 다른 리뷰의 지적은 확인에 적지 않는다.
#[test]
fn colliding_numbers_are_fixed_in_the_same_round() {
    let pair = Pair::open("second-numbers");
    pair.lab.write_review(&pair.second, &review_of(3), &["F-001", "F-002"], &[]);
    pair.review(&pair.first, 2, &["F-001"], &[]);
    pair.accept(2);
    let refused = pair.lab.shell(&pair.second, "pm session submit").exits(1);
    assert!(refused.contains("F-001 는 다른 리뷰가 먼저 썼다. F-003 부터 다시 매기고 같은 라운드로 낸다"), "{refused}");
    pair.lab.write_review(&pair.second, &review_of(3), &["F-002"], &["F-001"]);
    let refused = pair.lab.shell(&pair.second, "pm session submit").exits(1);
    assert!(refused.contains("확인에 같은 변경을 본 다른 리뷰의 지적이 있다: F-001 (02-code-reviewer.md)"), "{refused}");
    pair.review(&pair.second, 3, &["F-003"], &[]);
    pair.accept(3);
    let form = pair.fix(4);
    assert!(["F-001", "F-003"].iter().all(|id| form.contains(id)), "{form}");
}

/// 시험 사본은 먼저 맡은 쪽만 쓰고 둘째는 읽는다. 둘째를 맡기거나 둘째가 끝나도 그대로이고, 첫째가 끝나거나 거두어지면 둘째를 위해 다시 맞춘다.
#[test]
fn the_first_reviewer_holds_the_test_copy() {
    for (tag, withdrawn) in [("second-copy", false), ("second-copy-drop", true)] {
        let pair = Pair::open(tag);
        let file = pair.copy().join("a/x.txt");
        pair.lab.edit(&pair.first, &file, "결함\n").ok();
        let denied = pair.lab.edit(&pair.second, &file, "둘째의 결함\n").denial();
        assert!(denied.contains("시험 사본은 먼저 맡은 code-reviewer 가 쓰는 중이다. 그 리뷰가 끝나면 쓸 수 있다. 읽는 것은 된다"), "{denied}");
        assert!(pair.lab.shell(&pair.second, "pm session join code-reviewer#2").ok().contains("먼저 맡은 code-reviewer 가 쓰는 중이라 그 리뷰가 끝날 때까지는 읽기만 한다"));
        pair.pm("pm session end code-reviewer#2 --force");
        pair.lab.assigned_review_to(SECOND, CLUSTER, BY_CODEX);
        let second = pair.lab.row(SECOND).session;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "결함\n", "첫째가 쓰는 중이다");
        if withdrawn {
            pair.pm("pm session end code-reviewer --force");
        } else {
            pair.review(&pair.first, 2, &[], &[]);
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "쿠폰");
        pair.lab.edit(&second, &file, "둘째의 결함\n").ok();
        pair.review(&second, 3, &[], &[]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "둘째의 결함\n", "남은 리뷰가 없으면 맞추지 않는다");
    }
}

fn names_waiting(lab: &SessionLab) -> Vec<String> {
    lab.records().leases.into_iter().flat_map(|lease| lease.waiting).map(|waiting| waiting.name).collect()
}

/// 전체 시험은 한 번 돌고 두 리뷰를 맡긴 차례로 연다. 한 쪽을 거두거나 맡기지 못해도 다른 쪽은 열린다. 실패하면 둘 다 뜨지 않고 메시지는 하나다.
#[test]
fn both_wait_for_one_full_test() {
    static STAGES: [Stage<()>; 2] = [const { Stage::new() }; 2];
    let wait = |tag: &str, codex_first: bool| Rig::staged(&STAGES[usize::from(codex_first)], tag, || {
        let rig = Rig::submitted(tag);
        let mut order = [(FIRST, ""), (SECOND, BY_CODEX)];
        order.sort_by_key(|(name, _)| codex_first == (*name == FIRST));
        for (name, options) in order {
            let out = rig.lab.shell(PM_SESSION, &format!("pm session assign {name} {CLUSTER} '전체를 본다'{options}")).ok();
            assert!(out.contains("(전체 시험을 먼저 돌린다)"), "{out}");
        }
        assert_eq!(names_waiting(&rig.lab), order.map(|(name, _)| name));
        rig
    });
    let opened = |rig: &Rig| -> Vec<String> { rig.lab.records().sessions.into_iter().filter(|row| row.project_wide() && !row.work.is_empty()).map(|row| row.name).collect() };
    let dropped = |rig: &Rig| -> Vec<String> { rig.lab.mails().into_iter().map(|mail| mail.text).filter(|text| text.contains("맡기지 않았다")).collect() };

    let rig = wait("second-wait", false);
    let refused = rig.lab.shell(PM_SESSION, &format!("pm session assign {SECOND} {CLUSTER} '또'")).exits(1);
    assert!(refused.contains("`pm session end code-reviewer#2 --force`") && names_waiting(&rig.lab).len() == 2, "{refused}");
    assert!(rig.lab.shell(PM_SESSION, "pm session assign developer T-0001 '더'").exits(1).contains("전체 시험이 도는 중이다"));
    let listed = rig.lab.shell(PM_SESSION, "pm session list").ok();
    assert!([FIRST, SECOND].iter().all(|name| listed.contains(&format!("전체 시험을 기다리는 리뷰: {CLUSTER} → {name} ("))), "{listed}");
    let closing = rig.lab.shell(PM_SESSION, &format!("pm finish --cluster {CLUSTER} --task main --why '쿠폰 칸이 필요하다'")).exits(1);
    assert!([FIRST, SECOND].iter().all(|name| closing.contains(&format!("거두려면 `pm session end {name} --force`"))), "{closing}");
    rig.lab.watch_tests().ok();
    assert_eq!((rig.runs(), opened(&rig), names_waiting(&rig.lab).len(), dropped(&rig)), (1, vec![FIRST.to_string(), SECOND.to_string()], 0, vec![]));

    let rig = wait("second-wait-drop", false);
    assert!(rig.lab.shell(PM_SESSION, "pm session end code-reviewer --force").ok().contains("거둠: "));
    assert_eq!(names_waiting(&rig.lab), [SECOND]);
    rig.lab.watch_tests().ok();
    assert_eq!((rig.runs(), opened(&rig)), (1, vec![SECOND.to_string()]));

    // 그 사이 한 쪽의 하네스가 없어졌다. 먼저 맡길 것이든 뒤의 것이든 다른 쪽은 열린다.
    for (tag, codex_first) in [("second-wait-refused", false), ("second-wait-refused-first", true)] {
        let rig = wait(tag, codex_first);
        for entry in std::fs::read_dir(&rig.lab.bin).unwrap().map(|entry| entry.unwrap()).filter(|entry| entry.file_name().to_string_lossy().starts_with("codex")) {
            std::fs::remove_file(entry.path()).unwrap();
        }
        rig.lab.watch_tests().ok();
        let told = dropped(&rig);
        assert!(told.len() == 1 && told[0].starts_with(&format!("{CLUSTER} 의 리뷰(code-reviewer#2)를 맡기지 않았다. ")), "{told:?}");
        assert_eq!((rig.runs(), opened(&rig), names_waiting(&rig.lab).len()), (1, vec![FIRST.to_string()], 0));
    }

    let rig = wait("second-wait-red", false);
    write(&rig.red, "");
    rig.lab.watch_tests().ok();
    let told = dropped(&rig);
    assert!(told.len() == 1 && told[0].starts_with(&format!("{CLUSTER} 의 리뷰(code-reviewer, code-reviewer#2)를 맡기지 않았다. 전체 시험이 실패했다")), "{told:?}");
    assert_eq!((rig.runs(), opened(&rig).len(), names_waiting(&rig.lab).len()), (1, 0, 0));
}

/// 판정까지만 내고 거두어진 리뷰가 있는 티켓의 설계를 다시 내면, 그 뒤의 구현을 맡길 수 있고 남은 판정은 그 다음에 이어 낸다.
#[test]
fn a_verdict_left_before_a_new_design_goes_on() {
    let pair = Pair::open_alone("second-old-verdict");
    pair.lab.write_review(&pair.first, &review_of(2), &["F-001"], &[]);
    pair.lab.shell(&pair.first, "pm session submit").ok();
    pair.pm("pm session end code-reviewer --force");
    let architect = pair.lab.assigned("architect", "T-0001");
    let path = pair.lab.round(&round_of(3, "architect"));
    let head = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
    pair.lab.edit(&architect, &path, &format!("{head}\n\n## 경계 실측\n- 봤다\n\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n")).ok();
    pair.lab.shell(&architect, "pm session submit").ok();
    pair.pm("pm session assign developer T-0001 '다시'");
    pair.lab.shell(&pair.developer, "pm session inbox").ok();
    pair.lab.fill_round_with(&pair.developer, &round_of(4, "developer"), "다시 구현", &["둘째 사실"]);
    pair.lab.shell(&pair.developer, "pm session submit").ok();
    let first = pair.lab.assigned_review(CLUSTER);
    assert_eq!(pair.lab.row(FIRST).work[0].round.as_deref(), Some("T-0001/02-code-reviewer.md"));
    pair.lab.compare_lessons(&first);
    pair.lab.shell(&first, "pm session submit").ok();
    pair.accept(2);
    pair.lab.assigned_review(CLUSTER);
    pair.review(&pair.lab.row(FIRST).session, 5, &[], &["F-001"]);
    finish_as_shown(&pair.lab, &["T-0001"]);
}
