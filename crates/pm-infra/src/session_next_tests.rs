//! 글을 적고 다 내지 않은 리뷰가 남은 묶음의 모든 꼴. 티켓과 라운드는 메모리에 있고 git 을 부르지 않는다.

use super::*;
use crate::clock::SystemClock;
use crate::env::Env;
use crate::git::scripted::ScriptedGit;
use crate::out::Out;
use crate::pool_store::records_from;
use crate::paths::home_at;
use pm_core::review::PM_REVIEW_REFUSED_MARKER;
use pm_core::review_state::open_reviews_to_confirm;
use pm_core::round_form::{render_round_form, text_is_pending};
use pm_core::round_rules::Round;
use pm_core::worktree_records::Work;
use pm_core::session_rules::{with_submit_record, SubmitRecord, STAGE_VERDICT};

const ID: &str = "T-0001";
const CLUSTER: &str = "C-coupon";
const DEVELOPER: &str = "developer";
const ARCHITECT: &str = "architect";
const SECOND: &str = "code-reviewer#2";

/// 티켓 하나의 지금.
#[derive(Clone)]
struct Case {
    name: String,
    direct: bool,
    status: &'static str,
    /// PM 이 고친 것을 냈다.
    sent: bool,
    dispositions: String,
    rounds: Vec<Round>,
}

fn record(by: &str) -> SubmitRecord {
    SubmitRecord { submitted: "2026-12-27T00:00:00+00:00".into(), by: by.into(), harness: "claude".into(), model: None, commits: Vec::new(), tests: Vec::new(), pm: "2.0.0".into(), extra: Vec::new() }
}

/// 리뷰의 글. `finding` 은 새 지적, `resolved` 는 풀렸다고 확인한 지적들이다.
fn review_text(finding: Option<&str>, resolved: &[String]) -> String {
    let row = finding.map_or(String::new(), |id| {
        format!(r#"{{"id":"{id}","class":"implementation-defect","severity":"must-fix","authority":"목표","evidence":"a:1","recommendation":"고친다","fix_contract":{{"location":"a:1","failure":"받는다","design":"거절한다","test":"a/x.txt","command":"git --version","expected":"git version"}},"design_change":false}}"#)
    });
    let confirmed: Vec<String> = resolved.iter().map(|id| format!(r#"{{"id":"{id}","status":"resolved","evidence":"봤다"}}"#)).collect();
    let verdict = if finding.is_some() { "반려" } else { "통과" };
    format!(
        "## 리뷰 (code-reviewer · 2026-12-27)\n\n## must-fix\n- {}\n\n## 판정\n판정: {verdict}\n\n```pm-review-v1\n{{\"version\":3,\"findings\":[{row}],\"confirmations\":[{}]}}\n```\n",
        finding.unwrap_or("없음"),
        confirmed.join(",")
    )
}

impl Case {
    fn ordinal(&self) -> u64 {
        self.rounds.len() as u64 + 1
    }

    fn push(&mut self, role: &str, text: String) {
        let ordinal = self.ordinal();
        let pending = text_is_pending(role, &text).unwrap();
        self.rounds.push(Round { ordinal, role: role.into(), file_name: format!("{ordinal:02}-{role}.md"), text, pending });
    }

    /// 낸 구현이나 설계.
    fn work(&mut self, role: &str) {
        self.push(role, with_submit_record(&format!("## 일 ({role} · 2026-12-27)\n\n한 일\n"), &record(role)));
    }

    fn ticket(&self) -> TicketFacts {
        let tier = if self.direct { "pm-direct" } else { "normal" };
        let text = format!("---\nid: {ID}\ntitle: 쿠폰\nstatus: {}\ncluster: {CLUSTER}\ndesign: n/a\ntier: {tier}\n---\n\n# 쿠폰\n{}", self.status, self.dispositions);
        let text = if self.sent { with_submit_record(&text, &record("pm")) } else { text };
        TicketFacts::in_memory(ID, self.status, text, self.rounds.clone())
    }

    fn decide(&mut self, ordinal: u64, decision: &str) {
        let scope = if decision == "accepted" { "a/x.txt" } else { "" };
        self.dispositions.push_str(&format!(
            "\n```pm-review-disposition-v1\n{{\"version\":1,\"reviewer_role\":\"code-reviewer\",\"reviewer_ordinal\":{ordinal},\"dispositions\":[{{\"id\":\"F-{ordinal:03}\",\"decision\":\"{decision}\",\"reason\":\"맞다\",\"scope\":\"{scope}\",\"prerequisite\":\"\"}}]}}\n```\n"
        ));
    }
}

/// 다른 Reviewer 가 낸 리뷰.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Other {
    None,
    Passed,
    Undecided,
    Accepted,
    Rejected,
}

/// 남은 리뷰 라운드의 글.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Left {
    Reject,
    Pass,
    /// 판정까지 냈다.
    Verdict,
    /// 1.x 의 양식에 적었다.
    OldForm,
}

fn other(case: &mut Case, by: &str, kind: Other) {
    if kind == Other::None {
        return;
    }
    let ordinal = case.ordinal();
    let id = format!("F-{ordinal:03}");
    let text = review_text((kind != Other::Passed).then_some(id.as_str()), &[]);
    case.push(REVIEWER, with_submit_record(&text, &record(by)));
    match kind {
        Other::Accepted => case.decide(ordinal, "accepted"),
        Other::Rejected => case.decide(ordinal, "rejected"),
        _ => {}
    }
}

/// 이 이름의 양식이 보이는, 받아들였고 풀리지 않은 지적들.
fn confirmable(case: &Case, name: &str) -> Vec<String> {
    let ticket = case.ticket();
    let shown: Vec<String> = open_reviews_to_confirm(&ticket.text, &case.rounds, name).unwrap().into_iter().map(|(_, text)| text.to_string()).collect();
    accepted(&ticket).into_iter().filter(|id| shown.iter().any(|text| text.contains(&format!("\"id\":\"{id}\"")))).collect()
}

/// 둘째 Reviewer 가 적은 글. 앞에서 받아들인 지적은 풀렸다고 확인했다.
fn left_text(case: &Case, left: Left) -> String {
    let (id, resolved) = (format!("F-{:03}", case.ordinal()), confirmable(case, SECOND));
    let review_text = |finding| review_text(finding, &resolved);
    match left {
        Left::Reject => review_text(Some(&id)),
        Left::Pass => review_text(None),
        Left::Verdict => with_submit_record(&review_text(Some(&id)), &record(SECOND).with_review(Some(STAGE_VERDICT), "3f2a")),
        Left::OldForm => format!("{}\n1.x 에서 적은 글\n", review_text(Some(&id)).trim_end()),
    }
}

/// 남은 리뷰의 앞에 있는 것들.
fn beginnings() -> Vec<Case> {
    let new = |name: &str, direct: bool, sent: bool| Case { name: name.into(), direct, status: CLAIMED, sent, dispositions: String::new(), rounds: Vec::new() };
    let mut found = Vec::new();
    let mut add = |name: &str, direct: bool, sent: bool, build: &dyn Fn(&mut Case)| {
        let mut case = new(name, direct, sent);
        build(&mut case);
        found.push(case);
    };
    add("구현", false, false, &|case| case.work(DEVELOPER));
    for kind in [Other::Passed, Other::Accepted, Other::Rejected] {
        add(&format!("구현, {kind:?}, 고친 구현"), false, false, &|case| {
            case.work(DEVELOPER);
            other(case, REVIEWER, kind);
            case.work(DEVELOPER);
        });
    }
    add("설계", false, false, &|case| case.work(ARCHITECT));
    add("설계, 받아들임, 새 설계", false, false, &|case| {
        case.work(ARCHITECT);
        other(case, REVIEWER, Other::Accepted);
        case.work(ARCHITECT);
    });
    add("설계, 통과, 구현", false, false, &|case| {
        case.work(ARCHITECT);
        other(case, REVIEWER, Other::Passed);
        case.work(DEVELOPER);
    });
    add("pm-direct 를 냄", true, true, &|_| {});
    add("pm-direct 를 내지 않음", true, false, &|_| {});
    add("구현 뒤 pm-direct 를 냄", true, true, &|case| case.work(DEVELOPER));
    add("구현 뒤 pm-direct 를 내지 않음", true, false, &|case| case.work(DEVELOPER));
    found
}

/// 남은 리뷰의 뒤에 있는 것들.
const LATER: [(&str, &[&str]); 6] = [
    ("없음", &[]),
    ("고친 구현", &[DEVELOPER]),
    ("고친 구현과 통과", &[DEVELOPER, REVIEWER]),
    ("새 설계", &[ARCHITECT]),
    ("새 설계와 구현", &[ARCHITECT, DEVELOPER]),
    ("내지 않은 구현", &["unsent"]),
];

/// `put` 이 남은 리뷰를 넣은 모든 조합과 그 라운드의 순번.
fn cases(put: &dyn Fn(&mut Case)) -> Vec<(Case, u64)> {
    let kinds = [Other::Passed, Other::Undecided, Other::Accepted, Other::Rejected];
    let sides: Vec<(Other, Other)> = std::iter::once((Other::None, Other::None)).chain(kinds.map(|kind| (kind, Other::None))).chain(kinds.map(|kind| (Other::None, kind))).collect();
    let mut found = Vec::new();
    for start in beginnings() {
        for (before, after) in &sides {
            for (later, works) in LATER {
                // PM 이 직접 고치는 티켓의 구현은 라운드가 없다.
                if start.direct && !works.is_empty() {
                    continue;
                }
                let mut case = start.clone();
                case.name = format!("{} | 앞 {before:?} | 뒤 {after:?} | 그 뒤 {later}", start.name);
                other(&mut case, REVIEWER, *before);
                let ordinal = case.ordinal();
                put(&mut case);
                other(&mut case, REVIEWER, *after);
                for work in works {
                    match *work {
                        REVIEWER => {
                            let resolved = confirmable(&case, REVIEWER);
                            case.push(REVIEWER, with_submit_record(&review_text(None, &resolved), &record(REVIEWER)));
                        }
                        "unsent" => case.push(DEVELOPER, "## 일 (developer · 2026-12-27)\n\n고치는 중\n".into()),
                        role => case.work(role),
                    }
                }
                found.push((case, ordinal));
            }
        }
    }
    found
}

/// 받아들였고 풀리지 않은 지적들.
fn accepted(ticket: &TicketFacts) -> Vec<String> {
    parse_pm_review_accepted(&ticket.text, &ticket.settled_rounds()).map_or(Vec::new(), |found| found.accepted.into_iter().map(|(finding, _)| finding.id).collect())
}

/// `cluster_next` 가 읽은 티켓으로 답하는 것. git 을 부르면 `ScriptedGit` 이 멈춘다.
fn next(ticket: TicketFacts) -> ClusterNext {
    next_with(ticket, None)
}

/// `role` 이 있으면 그 역할의 세션이 이 티켓을 맡고 있다.
fn next_with(ticket: TicketFacts, role: Option<&str>) -> ClusterNext {
    let root = PathBuf::from("no-such-home");
    let (out, _) = Out::capture();
    let (env, git) = (Env::from_pairs(Vec::<(std::ffi::OsString, std::ffi::OsString)>::new()), ScriptedGit::new());
    let home = home_at(&root, None, None).unwrap();
    let ctx = Ctx { home: home.clone(), cwd: &root, env: &env, git: &git, out: &out, clock: &SystemClock };
    let mut records = records_from(&home, Vec::new()).unwrap();
    if let Some(role) = role {
        let mut row = SessionRow::new("main", role, "claude", OpenedBy::Pm, String::new());
        row.work.push(Work { message: 1, ticket: Some(ID.into()), cluster: None, doc: None, role: role.into(), module: None, covers: Vec::new(), slot: None, round: None, approved: None, commits: Vec::new(), since: String::new(), notice: None, extra: Vec::new() });
        records.add_session(row);
    }
    next_of(&ctx, &records, "main", CLUSTER, None, ClusterNext::default(), vec![Ok(ticket)]).map_err(|_| "엔진 오류").unwrap()
}

/// 글을 적고 다 내지 않은 리뷰가 있으면 어느 조합에서도 닫히지 않고 할 일이 있다. 보인 명령을 따라가면 닫히는지는 pm-cli 의 `cluster_walk_tests` 가 본다.
#[test]
fn a_written_review_always_holds_the_cluster() {
    let mut count = 0;
    for left in [Left::Reject, Left::OldForm] {
        for (case, _) in cases(&|case| {
            let text = left_text(case, left);
            case.push(REVIEWER, text);
        }) {
            let now = next(case.ticket());
            assert!(!now.closable && !now.items.is_empty(), "[{left:?} | {}]", case.name);
            count += 1;
        }
    }
    assert_eq!(count, 828);
}

/// 단계와 보이는 이름표는 어긋나지 않는다. 일하는 중인 티켓에는 단계만 있고 할 일 줄이 없다.
#[test]
fn the_step_agrees_with_what_is_next() {
    let mut steps = std::collections::BTreeSet::new();
    let all = [Left::Reject, Left::Pass, Left::Verdict, Left::OldForm].into_iter().flat_map(|left| {
        let put = move |case: &mut Case| {
            let text = left_text(case, left);
            case.push(REVIEWER, text);
        };
        cases(&put)
    });
    for case in beginnings().into_iter().chain(all.map(|(case, _)| case)) {
        let now = next(case.ticket());
        let step = step_of(&now.members, false).unwrap();
        steps.insert(step);
        if now.closable {
            assert_eq!(step, if now.direct.is_some() { Step::Build } else { Step::Merge }, "[{}]", case.name);
        } else {
            assert_ne!(step, Step::Merge, "[{}]", case.name);
        }
        let expected = match label(&now.items, Some(step)) {
            // 종결과 직접 고치기의 줄은 여기에 들지 않는다.
            _ if now.closable => step,
            Some("설계 맡기기" | "설계 리뷰 맡기기") => Step::Design,
            Some(DEVELOP_LABEL | FIX_LABEL) => Step::Build,
            Some("지적 정하기" | "리뷰 맡기기") => Step::Review,
            Some(other) => panic!("[{}] {other}", case.name),
            None => step,
        };
        assert_eq!(step, expected, "[{}]", case.name);
        assert_eq!(now.items.iter().any(|item| item.group == NextGroup::Stuck), now.halt == Some(Halt::Record), "[{}]", case.name);

        for (role, at) in [(DEVELOPER, Step::Build), (ARCHITECT, Step::Design)] {
            let busy = next_with(case.ticket(), Some(role));
            assert!(busy.items.is_empty() && step_of(&busy.members, false) == Some(at), "[{} | {role}]", case.name);
        }
    }
    assert_eq!(steps.len(), 4);
}

/// 1.x 의 리뷰는 판정의 글과 블록이 서로 다를 수 있다. 막고, 다시 리뷰하는 명령을 보인다.
#[test]
fn an_unreadable_verdict_is_reviewed_again() {
    let mut case = beginnings().remove(0);
    other(&mut case, REVIEWER, Other::Accepted);
    case.work(DEVELOPER);
    let text = review_text(None, &confirmable(&case, REVIEWER)).replace("- 없음", "- 고칠 것이 있다").replace("판정: 통과", "판정: 반려");
    case.push(REVIEWER, with_submit_record(&text, &record(REVIEWER)));
    let now = next(case.ticket());
    assert!(!now.closable && now.items[0].text.contains("`pm session assign code-reviewer C-coupon '<글>'`"), "{:?}", now.items[0].text);
}

/// 빈 양식과 1.x 의 엔진이 거부한 라운드, 끝난 티켓의 옛 라운드는 없는 것과 같다.
#[test]
fn a_round_without_a_review_changes_nothing() {
    let blank = render_round_form(REVIEWER, "---\nid: T-0001\n---\n", "2026-12-27", Vec::new(), &[]).unwrap().text;
    let refused = |case: &Case| format!("{}\n<!-- {PM_REVIEW_REFUSED_MARKER} role=code-reviewer -->\n", left_text(case, Left::Reject).trim_end());
    let same = |case: &Case, ordinal: u64| {
        let mut without = case.clone();
        without.rounds.remove(ordinal as usize - 1);
        let (with, without) = (next(case.ticket()), next(without.ticket()));
        let shown = |next: &ClusterNext| (next.closable, next.items.iter().map(|item| item.text.clone()).collect::<Vec<_>>());
        assert_eq!(shown(&with), shown(&without), "[{}]", case.name);
    };
    let old_blank = include_str!("../../pm-cli/tests/fixtures/bridge_v111/rounds/code-reviewer.md").replace("\r\n", "\n");
    for text in [&(|case: &Case| if case.ordinal().is_multiple_of(2) { blank.clone() } else { old_blank.clone() }) as &dyn Fn(&Case) -> String, &refused] {
        for (case, ordinal) in cases(&|case| {
            let text = text(case);
            case.push(REVIEWER, text);
        }) {
            same(&case, ordinal);
        }
    }
    for left in [Left::Reject, Left::Pass, Left::Verdict, Left::OldForm] {
        let mut case = beginnings().remove(0);
        case.name = format!("끝난 티켓 {left:?}");
        case.status = DONE;
        let text = left_text(&case, left);
        case.push(REVIEWER, text);
        case.work(DEVELOPER);
        case.push(REVIEWER, with_submit_record(&review_text(None, &[]), &record(REVIEWER)));
        same(&case, 2);
        assert!(next(case.ticket()).closable, "{}", case.name);
    }
}
