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
use pm_core::session_rules::{review_stage, with_submit_record, SubmitRecord, STAGE_COMPARE, STAGE_VERDICT};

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
    let root = PathBuf::from("no-such-home");
    let (out, _) = Out::capture();
    let (env, git) = (Env::from_pairs(Vec::<(std::ffi::OsString, std::ffi::OsString)>::new()), ScriptedGit::new());
    let home = home_at(&root, None, None).unwrap();
    let ctx = Ctx { home: home.clone(), cwd: &root, env: &env, git: &git, out: &out, clock: &SystemClock };
    let records = records_from(&home, Vec::new()).unwrap();
    next_of(&ctx, &records, "main", CLUSTER, None, ClusterNext::default(), vec![Ok(ticket)]).map_err(|_| "엔진 오류").unwrap()
}

/// 보인 첫 줄의 명령을 차례로 한다. 맡기기는 `assign_plan` 이 받는 때에만 하고, 이어 쓰는 라운드의 순번을 돌려준다.
fn follow(case: &mut Case, item: &NextItem, decision: &str) -> Option<u64> {
    let commands: Vec<&str> = item.text.split('`').skip(1).step_by(2).filter(|command| command.starts_with("pm ")).collect();
    assert!(!commands.is_empty(), "[{}] 명령이 없다: {}", case.name, item.text);
    commands.into_iter().filter_map(|command| run(case, command, decision)).last()
}

fn run(case: &mut Case, command: &str, decision: &str) -> Option<u64> {
    let (ticket, name, text) = (case.ticket(), case.name.clone(), command);
    let words: Vec<&str> = command.split(' ').collect();
    match words[..] {
        ["pm", "session", "assign", by, ref rest @ ..] if by.starts_with(REVIEWER) => {
            let of_design = rest.contains(&"--design");
            let ready = if of_design {
                ticket.design_to_review().is_some()
            } else if case.direct {
                case.sent
            } else {
                ticket.last_submitted(DEVELOPER).is_some() && ticket.unsent_development().is_none() && !ticket.reviews_design(u64::MAX)
            };
            assert!(ready, "[{name}] 거절되는 명령: {text}");
            let Some(open) = ticket.open_round(REVIEWER, by, &[]).map(|round| round.ordinal) else {
                let resolved = confirmable(case, by);
                case.push(REVIEWER, with_submit_record(&review_text(None, &resolved), &record(by)));
                return None;
            };
            let round = &mut case.rounds[open as usize - 1];
            let stage = (review_stage(&submit_records(&round.text)) == ReviewStage::Verdict).then_some(STAGE_COMPARE);
            round.text = with_submit_record(&round.text, &record(by).with_review(stage, "3f2a"));
            return Some(open);
        }
        ["pm", "session", "assign", DEVELOPER, ..] => {
            let form = render_round_form(DEVELOPER, &ticket.text, "2026-12-27", Vec::new(), &ticket.settled_rounds());
            assert!(form.is_ok(), "[{name}] 구현의 양식을 만들 수 없다: {text}");
            match ticket.unsent_development().map(|round| round.ordinal as usize - 1) {
                Some(at) => case.rounds[at].text = with_submit_record(&case.rounds[at].text, &record(DEVELOPER)),
                None => case.work(DEVELOPER),
            }
        }
        ["pm", "session", "assign", ARCHITECT, ..] => case.work(ARCHITECT),
        ["pm", "session", "submit", ..] => case.sent = true,
        ["pm", "board", "tier", ID, "normal"] => {
            assert!(ticket.last_submitted(DEVELOPER).is_some(), "[{name}] 구현 라운드가 없다: {text}");
            case.direct = false;
        }
        ["pm", "board", "review", "disposition-template", ..] => {
            let ordinal = words.iter().position(|word| *word == "--ordinal").map(|at| words[at + 1].parse().unwrap());
            case.decide(ordinal.unwrap_or_else(|| ticket.last_submitted(REVIEWER).unwrap().ordinal), decision);
        }
        _ => panic!("[{name}] 모르는 명령: {text}"),
    }
    None
}

fn is_done(case: &Case, ordinal: u64) -> bool {
    review_stage(&submit_records(&case.rounds[ordinal as usize - 1].text)) == ReviewStage::Done
}

/// 닫힐 때까지 보인 첫 줄만 따라간다. `left` 는 남은 리뷰의 순번이다. 그것을 내기 전에는 닫히지 않고, 먼저 할 일이 없으면 첫 명령이 그 라운드를 이어 쓴다.
fn close(mut case: Case, left: Option<u64>, decision: &str) {
    let mut steps = Vec::new();
    loop {
        let (ticket, now) = (case.ticket(), next(case.ticket()));
        let waiting = left.is_some_and(|ordinal| !is_done(&case, ordinal));
        assert!(!(waiting && now.closable), "[{}] 닫힌다: {steps:#?}", case.name);
        if now.closable {
            assert_eq!(accepted(&ticket), Vec::<String>::new(), "[{}] 확인하지 않은 지적이 있는데 닫힌다: {steps:#?}", case.name);
            return;
        }
        let item = now.items.first().unwrap_or_else(|| panic!("[{}] 할 일이 없다: {steps:#?}", case.name));
        steps.push(format!("{}: {}", item.label, item.text));
        assert!(steps.len() < 20, "[{}] 끝나지 않는다: {steps:#?}", case.name);
        // 정할 지적이 있거나, 낼 것이 있어 리뷰를 맡길 수 없는 때.
        let first = undecided(&ticket).is_ok_and(|reviews| !reviews.is_empty())
            || (case.direct && !case.sent)
            || (!case.direct && !left.is_some_and(|ordinal| ticket.reviews_design(ordinal)) && (ticket.unsent_development().is_some() || ticket.reviews_design(u64::MAX)));
        let went = follow(&mut case, item, decision);
        assert!(!waiting || first || went == left, "[{}] 남은 라운드를 이어 쓰지 않는다: {steps:#?}", case.name);
    }
}

/// 글을 적고 다 내지 않은 리뷰가 있으면 닫지 않고, 보인 명령만 따라가면 그 라운드를 내고 닫힌다. 반려를 적은 것은 모든 조합을, 다른 글은 다른 Reviewer 가 통과한
/// 조합까지를 본다.
#[test]
fn a_written_review_always_holds_the_cluster() {
    let mut work = Vec::new();
    for left in [Left::Reject, Left::Pass, Left::Verdict, Left::OldForm] {
        for (mut case, ordinal) in cases(&|case| {
            let text = left_text(case, left);
            case.push(REVIEWER, text);
        }) {
            // 설계의 리뷰는 한 번에 낸다.
            let skipped = left == Left::Verdict && case.ticket().reviews_design(ordinal);
            let decided = [Other::Undecided, Other::Accepted, Other::Rejected].iter().any(|kind| case.name.contains(&format!("앞 {kind:?}")) || case.name.contains(&format!("뒤 {kind:?}")));
            if skipped || (left != Left::Reject && decided) {
                continue;
            }
            case.name = format!("{left:?} | {}", case.name);
            if left == Left::Reject && case.name.ends_with("그 뒤 없음") {
                work.push((case.clone(), Some(ordinal), "rejected"));
            }
            work.push((case, Some(ordinal), "accepted"));
        }
    }
    assert_eq!(work.len(), 891);
    close_all(&work);
}

/// 받아들인 지적의 확인.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Confirms {
    Silent,
    Resolved,
    Unresolved,
}

/// `by` 가 낸 리뷰. 양식이 보인 지적의 확인과 새 지적이다.
fn review(case: &mut Case, by: &str, confirms: Confirms, new: Other) {
    let ids = if confirms == Confirms::Silent { Vec::new() } else { confirmable(case, by) };
    let ordinal = case.ordinal();
    let id = format!("F-{ordinal:03}");
    let mut text = review_text((new != Other::Passed).then_some(id.as_str()), &ids);
    if confirms == Confirms::Unresolved {
        text = text.replace("\"status\":\"resolved\"", "\"status\":\"unresolved\"");
    }
    case.push(REVIEWER, with_submit_record(&text, &record(by)));
    if let Some(decision) = match new { Other::Accepted => Some("accepted"), Other::Rejected => Some("rejected"), _ => None } {
        case.decide(ordinal, decision);
    }
}

/// 남은 리뷰가 없는 평범한 티켓. 받아들인 지적을 고친 뒤의 리뷰, 그 뒤에 고친 것, 그 뒤의 리뷰가 어떤 것이든 막혔으면 되는 명령이 있고, 따라가면 확인하지 않은
/// 지적 없이 닫힌다. 첫 지적을 어느 리뷰도 풀렸다고 적지 않았으면 처음부터 닫히지는 않는다.
#[test]
fn every_reviewed_ticket_has_a_way_to_close() {
    let mut work = Vec::new();
    let confirms = [Confirms::Silent, Confirms::Resolved, Confirms::Unresolved];
    for first in confirms {
        for new in [Other::Passed, Other::Undecided, Other::Accepted, Other::Rejected] {
            for by in [REVIEWER, SECOND] {
                let mut start = beginnings().remove(0);
                other(&mut start, REVIEWER, Other::Accepted);
                start.work(DEVELOPER);
                review(&mut start, by, first, new);
                start.name = format!("평범함 | {by} {first:?} {new:?}");
                for fixed in [false, true] {
                    let mut start = start.clone();
                    if fixed {
                        start.work(DEVELOPER);
                        start.name.push_str(" | 고친 구현");
                    }
                    for direct in [false, true] {
                        let mut case = start.clone();
                        (case.direct, case.sent) = (direct, direct);
                        case.name.push_str(if direct { " | pm-direct" } else { "" });
                        let now = next(case.ticket());
                        assert!(first == Confirms::Resolved || !now.closable, "[{}] 닫힌다", case.name);
                        assert!(first != Confirms::Resolved || !matches!(new, Other::Passed | Other::Rejected) || now.closable, "[{}] 막힌다: {:?}", case.name, now.items.first().map(|item| &item.text));
                        work.push((case, None, "accepted"));
                    }
                    for (again, last) in confirms.into_iter().flat_map(|again| [(again, Other::Passed), (again, Other::Rejected)]) {
                        let mut case = start.clone();
                        review(&mut case, REVIEWER, again, last);
                        case.name.push_str(&format!(" | {again:?} {last:?}"));
                        work.push((case, None, "rejected"));
                    }
                }
            }
        }
    }
    assert_eq!(work.len(), 384);
    close_all(&work);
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
    close(case, None, "accepted");
}

fn close_all(work: &[(Case, Option<u64>, &str)]) {
    std::thread::scope(|scope| {
        for part in work.chunks(work.len().div_ceil(4)) {
            scope.spawn(move || part.iter().for_each(|(case, ordinal, decision)| close(case.clone(), *ordinal, decision)));
        }
    });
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
