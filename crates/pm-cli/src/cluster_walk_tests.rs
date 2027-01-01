//! 묶음이 어떤 상태가 되든 보인 첫 명령만 따라가면 닫히는지 본다. 맡길 티켓 고르기, 양식, 제출의 검사, 종결의 확인은 제품의 함수를 그대로 부른다. 티켓과
//! 라운드는 메모리에 있고 프로세스를 띄우지 않는다. 시험이 정하는 것은 맡은 세션과 PM 이 쓰는 글뿐이다.

use crate::assign_plan::{draw_round, gap_problem, members_to_assign, no_design_problem, unreviewable, DrawnRound, Kind};
use crate::session_submit::{closed_text, review_way, round_problem, unanswered, Review, Submitting};
use pm_core::exit::PmError;
use pm_core::review::{MachineConfirmation, ReviewErrorCode, PM_REVIEW_BLOCK, PM_REVIEW_CONFIRMATION_RESOLVED, PM_REVIEW_VERIFY_BLOCK};
use pm_core::review_contract::{merge_pm_review_confirmation_section, render_pm_review_confirmation_section, render_pm_review_disposition_template};
use pm_core::review_state::{parse_pm_review_accepted, review_completion_problem};
use pm_core::round_rules::Round;
use pm_core::session_rules::{name_for_tickets, parse_session_name, review_stage, submit_records, with_submit_record, ReviewStage, SessionRole, SubmitRecord, STAGE_COMPARE, STAGE_VERDICT};
use pm_core::ticket_rules::parse_ticket_text;
use pm_core::worktree_records::Work;
use pm_infra::clock::SystemClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::{GitError, GitOutput, GitRunner};
use pm_infra::out::Out;
use pm_infra::paths::home_at;
use pm_infra::pool_store::read_records;
use pm_infra::review_resolve::to_confirm;
use pm_infra::session_board::TicketFacts;
use pm_infra::session_next::{next_of, ClusterNext, NextItem};
use pm_pycompat::pyjson::{loads, JValue};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

const CLUSTER: &str = "C-coupon";
const TODAY: &str = "2026-12-27";
const FIRST: &str = "code-reviewer";
const SECOND: &str = "code-reviewer#2";
/// 보인 명령만 따라가 닫혀야 하는 걸음의 수.
const STEPS: usize = 40;

struct NoGit;

impl GitRunner for NoGit {
    fn run(&self, _: &std::path::Path, args: &[&str], _: &[(&str, &str)], _: Option<Duration>) -> Result<GitOutput, GitError> {
        panic!("git 을 불렀다: {args:?}");
    }
}

// ── 맡은 세션과 PM 이 하는 것 ───────────────────────────────────────────────

/// Reviewer 가 묶음의 첫 티켓에 하는 것. 다른 티켓은 모두 풀림으로 적고 통과한다.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fill {
    /// 양식의 지적을 모두 풀렸다고 적고 통과한다.
    Resolve,
    /// 새 지적을 낸다. PM 이 받아들인다.
    NewAccepted,
    /// 새 지적을 낸다. PM 이 물리친다.
    NewRejected,
    /// 필수가 아닌 새 지적을 내고 통과한다. PM 이 받아들인다.
    Suggests,
    /// 양식의 첫 지적을 빠뜨리고 통과한다.
    Skip,
    /// 풀리지 않았다고 적는다.
    Unresolved,
    /// 새 지적과 판정까지만 내고 거두어진다. 구현을 보지 않는 리뷰면 적기만 한다.
    Verdict,
    /// 새 지적을 적고 내지 않은 채 거두어진다.
    Written,
    /// 빈 양식인 채 거두어진다.
    Blank,
}

/// 그 뒤에 PM 이 보인 명령과 상관없이 하는 것. 거절되면 하지 않은 것이다.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Then {
    Nothing,
    /// 첫 티켓을 `pm-direct` 로 바꾼다.
    Direct,
    /// 그러고 고친 것을 낸다.
    DirectSent,
    /// 첫 티켓의 설계를 맡긴다.
    Redesign,
    /// 첫 티켓의 구현을 맡긴다.
    Fix,
    /// 다음 리뷰를 바로 둘째 이름에 맡긴다.
    Beside,
    /// 다음 리뷰를 바로 같은 이름에 맡긴다.
    Again,
}

const FILLS: [Fill; 9] = [Fill::Resolve, Fill::Suggests, Fill::NewAccepted, Fill::NewRejected, Fill::Skip, Fill::Unresolved, Fill::Verdict, Fill::Written, Fill::Blank];
const LAST_FILLS: [Fill; 2] = [Fill::Resolve, Fill::Skip];
const THENS: [Then; 7] = [Then::Nothing, Then::Direct, Then::DirectSent, Then::Redesign, Then::Fix, Then::Beside, Then::Again];

/// 묶음의 처음.
#[derive(Clone, Copy, Debug)]
struct Start {
    /// 티켓마다의 (난이도, 설계가 필요한가).
    tickets: &'static [(&'static str, bool)],
    /// 고친 것을 명령으로 확인할 수 있다고 적는가.
    verifiable: bool,
}

const STARTS: [Start; 8] = [
    Start { tickets: &[("normal", false)], verifiable: false },
    Start { tickets: &[("normal", false)], verifiable: true },
    Start { tickets: &[("pm-direct", false)], verifiable: false },
    Start { tickets: &[("normal", true)], verifiable: false },
    Start { tickets: &[("normal", false), ("normal", false)], verifiable: false },
    Start { tickets: &[("normal", true), ("normal", false)], verifiable: true },
    Start { tickets: &[("normal", false), ("pm-direct", false)], verifiable: true },
    Start { tickets: &[("pm-direct", false), ("normal", false)], verifiable: false },
];

// ── 묶음 ────────────────────────────────────────────────────────────────────

#[derive(Clone)]
struct Item {
    id: String,
    text: String,
    rounds: Vec<Round>,
}

#[derive(Clone)]
struct World {
    items: Vec<Item>,
    verifiable: bool,
    /// PM 이 물리칠 지적들.
    unwanted: Vec<String>,
}

fn record(by: &str) -> SubmitRecord {
    SubmitRecord { submitted: "2026-12-27T00:00:00+00:00".into(), by: by.into(), harness: "claude".into(), model: None, commits: Vec::new(), tests: Vec::new(), pm: "2.0.0".into(), extra: Vec::new() }
}

fn said(error: PmError) -> String {
    match error {
        PmError::Reject(text) => text,
        PmError::Engine(error) => error.lines().join("\n"),
    }
}

/// 양식의 블록 `kind` 에서 배열 `key` 의 행마다의 `id`.
fn ids_in(text: &str, kind: &str, key: &str) -> Vec<String> {
    let Some((_, inside)) = text.split_once(&format!("```{kind}\n")) else { return Vec::new() };
    let block = loads(&inside.split("\n```").next().unwrap().replace("<true|false>", "true")).unwrap();
    let Some(JValue::Arr(rows)) = block.get(key) else { return Vec::new() };
    rows.iter().map(|row| row.get("id").and_then(JValue::as_str).unwrap().to_string()).filter(|id| id != "F-NNN").collect()
}

/// 글에 나온 지적 번호들.
fn finding_ids(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).filter(|word| word.starts_with("F-")).map(str::to_string).collect()
}

/// 양식의 울타리 블록 `kind` 의 안을 바꾼다.
fn with_block(form: &str, kind: &str, inside: &str) -> String {
    let start = form.find(&format!("```{kind}\n")).unwrap() + kind.len() + 4;
    let end = start + form[start..].find("\n```").unwrap();
    format!("{}{inside}{}", &form[..start], &form[end..])
}

fn finding(id: &str, severity: &str) -> String {
    format!(r#"{{"id":"{id}","class":"implementation-defect","severity":"{severity}","authority":"목표","evidence":"a:1","recommendation":"고친다","fix_contract":{{"location":"a:1","failure":"받는다","design":"거절한다","test":"a/x.txt","command":"git --version","expected":"git version"}},"design_change":false}}"#)
}

impl Item {
    fn facts(&self) -> TicketFacts {
        let (front, _) = parse_ticket_text(&self.text, &self.id).unwrap();
        TicketFacts::from_parts(&self.id, "claimed".into(), PathBuf::new(), front, self.text.clone(), self.rounds.clone()).unwrap()
    }

    fn has(&self, part: &str) -> bool {
        self.rounds.iter().any(|round| round.text.contains(part))
    }

    fn write(&mut self, file: &str, text: String) {
        let round = self.rounds.iter_mut().find(|round| round.file_name == file).unwrap();
        // 채운 글은 빈 양식이 아니다. 걸음마다 다시 견주면 시험의 절반이 그것이다.
        round.pending = false;
        round.text = text;
    }

    fn round(&self, file: &str) -> &Round {
        self.rounds.iter().find(|round| round.file_name == file).unwrap()
    }

    /// `role` 의 라운드를 이어 쓰거나 새 양식으로 연다. 그 파일의 이름이다.
    fn draw(&mut self, role: SessionRole, name: &str) -> Result<String, String> {
        match draw_round(TODAY, role.as_str(), name, &self.facts(), false, &[]).map_err(said)?? {
            DrawnRound::Continue(file) => Ok(file),
            DrawnRound::Open(form) => {
                let ordinal = self.rounds.len() as u64 + 1;
                let file = format!("{ordinal:02}-{}.md", role.as_str());
                self.rounds.push(Round { ordinal, role: role.as_str().into(), file_name: file.clone(), text: form.text.clone(), pending: true });
                Ok(file)
            }
        }
    }

    fn work(&self, role: SessionRole, file: &str) -> Work {
        Work {
            message: 1,
            ticket: Some(self.id.clone()),
            cluster: Some(CLUSTER.into()),
            doc: None,
            role: role.as_str().into(),
            module: None,
            covers: Vec::new(),
            slot: Some("work/shop_1".into()),
            round: Some(format!("{}/{file}", self.id)),
            approved: None,
            commits: Vec::new(),
            since: String::new(),
            notice: None,
            extra: Vec::new(),
        }
    }

    fn submitting(&self, role: SessionRole, file: &str) -> Submitting {
        Submitting { work: self.work(role, file), ticket: self.facts() }
    }

    /// 리뷰 양식을 채운다. 거두어진 세션이 적다 만 글은 그대로 둔다.
    fn fill_review(&mut self, file: &str, fill: Fill) -> Option<String> {
        let form = &self.round(file).text;
        if !self.round(file).pending || fill == Fill::Blank {
            return None;
        }
        let new = matches!(fill, Fill::Suggests | Fill::NewAccepted | Fill::NewRejected | Fill::Verdict | Fill::Written).then(|| ids_in(form, PM_REVIEW_BLOCK, "findings").pop().unwrap_or("F-001".into()));
        let mut asked = ids_in(form, PM_REVIEW_BLOCK, "confirmations");
        if fill == Fill::Skip && !asked.is_empty() {
            asked.remove(0);
        }
        let unsolved = fill == Fill::Unresolved && !asked.is_empty();
        let status = if unsolved { "unresolved" } else { "resolved" };
        let must_fix: Vec<String> = new.iter().filter(|_| fill != Fill::Suggests).cloned().chain(asked.iter().filter(|_| unsolved).cloned()).collect();
        let confirmed: Vec<String> = asked.iter().map(|id| format!(r#"{{"id":"{id}","status":"{status}","evidence":"봤다"}}"#)).collect();
        let block = format!(r#"{{"version":3,"findings":[{}],"confirmations":[{}]}}"#, new.as_deref().map(|id| finding(id, if fill == Fill::Suggests { "suggestion" } else { "must-fix" })).unwrap_or_default(), confirmed.join(","));
        let answers: String = form.lines().filter(|line| line.ends_with(": <충족|미충족>, <근거>")).map(|line| line.replace("<충족|미충족>, <근거>", "충족, 봤다\n")).collect();
        let (verdict, listed) = if must_fix.is_empty() { ("통과", "없음".to_string()) } else { ("반려", must_fix.join(", ")) };
        let text = format!("{}\n\n## 완료 조건\n{answers}\n## must-fix\n- {listed}\n\n## 판정\n판정: {verdict}\n\n```{PM_REVIEW_BLOCK}\n{block}\n```\n", form.lines().next().unwrap());
        self.write(file, text);
        new
    }

    /// 구현 양식을 채운다.
    fn fill_development(&mut self, file: &str, verifiable: bool) {
        let form = self.round(file).text.replace("<충족 근거>", "다시 했다").replace("<모듈 문서에 남길 사실을 한 건씩. 없으면 \"없음\">", "없음");
        let ids = ids_in(&form, PM_REVIEW_VERIFY_BLOCK, "verifications");
        let row = |id: &String| match verifiable {
            true => format!(r#"{{"id":"{id}","machine_verifiable":true,"command":"git --version","expected":"git version","before":"받는다","reason":""}}"#),
            false => format!(r#"{{"id":"{id}","machine_verifiable":false,"command":"","expected":"git version","before":"","reason":"design-judgment"}}"#),
        };
        let rows: Vec<String> = ids.iter().map(row).collect();
        let form = if rows.is_empty() { form } else { with_block(&form, PM_REVIEW_VERIFY_BLOCK, &format!(r#"{{"version":1,"verifications":[{}]}}"#, rows.join(","))) };
        self.write(file, format!("{form}\n고쳤다.\n"));
    }
}

impl World {
    fn new(start: Start) -> World {
        let items = start.tickets.iter().zip(1..).map(|((tier, design), number)| Item {
            id: format!("T-000{number}"),
            text: format!("---\nid: T-000{number}\ntitle: 쿠폰\nstatus: claimed\ncluster: {CLUSTER}\ndesign: {}\ntier: {tier}\n---\n\n# 쿠폰\n\n## 완료 조건\n- [x] 빈 칸을 거절한다\n", if *design { "required" } else { "n/a" }),
            rounds: Vec::new(),
        });
        let mut world = World { items: items.collect(), verifiable: start.verifiable, unwanted: Vec::new() };
        let direct: Vec<String> = start.tickets.iter().zip(&world.items).filter(|((tier, _), _)| *tier == "pm-direct").map(|(_, item)| item.id.clone()).collect();
        direct.iter().for_each(|id| world.send(id));
        world
    }

    fn item(&mut self, id: &str) -> &mut Item {
        self.items.iter_mut().find(|item| item.id == id).unwrap()
    }

    fn next(&self) -> Result<ClusterNext, String> {
        let root = PathBuf::from("no-such-home");
        let (out, _) = Out::capture();
        let env = Env::from_pairs(Vec::<(String, String)>::new());
        let home = home_at(&root, None, None).unwrap();
        let ctx = Ctx { home: home.clone(), cwd: &root, env: &env, git: &NoGit, out: &out, clock: &SystemClock };
        let records = read_records(&home).unwrap();
        next_of(&ctx, &records, "main", CLUSTER, None, ClusterNext::default(), self.items.iter().map(|item| Ok(item.facts())).collect()).map_err(said)
    }

    /// 리뷰를 맡기고, 맡은 세션이 `fill` 대로 한다.
    fn review(&mut self, name: &str, target: &str, design: bool, fill: Fill) -> Result<(), String> {
        let kind = Kind::of(&parse_session_name(name)?, design)?;
        let found: Vec<TicketFacts> = self.items.iter().filter(|item| target == CLUSTER || item.id == target).map(Item::facts).collect();
        let mut problems = Vec::new();
        // 티켓 번호로 적은 설계 리뷰는 그 티켓을 그대로 맡긴다.
        let tickets = if target == CLUSTER {
            members_to_assign(kind, "리뷰", "main", CLUSTER, found, &mut problems).map_err(said)?
        } else {
            problems.extend(found.iter().filter_map(|ticket| no_design_problem(kind, ticket)));
            found
        };
        if kind == Kind::Review {
            problems.extend(unreviewable(&tickets, &|_| false).map_err(said)?);
        }
        if !problems.is_empty() {
            return Err(problems.join("\n"));
        }
        let role = SessionRole::CodeReviewer;
        let mut works = Vec::new();
        for ticket in &tickets {
            let first = self.items[0].id == ticket.id;
            let item = self.item(&ticket.id);
            let file = item.draw(role, name)?;
            let fill = if first { fill } else { Fill::Resolve };
            let new = item.fill_review(&file, fill);
            works.push(item.work(role, &file));
            if matches!(fill, Fill::NewRejected) {
                self.unwanted.extend(new);
            }
        }
        if matches!(fill, Fill::Written | Fill::Blank) {
            return Ok(());
        }
        // 판정과 대조로 두 번까지 낸다.
        for _ in 0..2 {
            let facts: Vec<(TicketFacts, String)> = works.iter().map(|work| self.reading(work)).collect();
            let together: Vec<(TicketFacts, &str)> = facts.iter().map(|(facts, file)| (facts.clone(), file.as_str())).collect();
            let mut mine = works.clone();
            let stage = |work: &Work| {
                let (facts, file) = self.reading(work);
                let round = facts.rounds.iter().find(|round| round.file_name == file).unwrap().text.clone();
                Ok(review_stage(&submit_records(&round)))
            };
            let way = review_way(&together, name, &mut mine, &stage).map_err(said)?;
            if way == Review::Once && fill == Fill::Verdict {
                return Ok(());
            }
            for work in &mine {
                self.submit(role, work, Some(way), name)?;
            }
            if way != Review::Verdict || fill == Fill::Verdict {
                return Ok(());
            }
        }
        Ok(())
    }

    fn reading(&self, work: &Work) -> (TicketFacts, String) {
        let item = self.items.iter().find(|item| Some(&item.id) == work.ticket.as_ref()).unwrap();
        (item.facts(), work.round.as_deref().unwrap().rsplit('/').next().unwrap().to_string())
    }

    /// 라운드 하나를 낸다. 리뷰가 거절되면 그 까닭대로 한 번 고친다.
    fn submit(&mut self, role: SessionRole, work: &Work, way: Option<Review>, name: &str) -> Result<(), String> {
        let (id, file) = (work.ticket.clone().unwrap(), self.reading(work).1);
        let item = self.item(&id);
        if way == Some(Review::Compare) {
            let text = item.round(&file).text.replace("<맞음|틀림>, <까닭>", "맞음");
            item.write(&file, text);
        }
        let refusal = |item: &Item| -> Result<Option<String>, String> {
            let mine = item.submitting(role, &file);
            Ok(round_problem(&mine, way, name).map_err(said)?.or_else(|| unanswered(&mine)))
        };
        if let Some(problem) = refusal(item)? {
            let text = item.round(&file).text.clone();
            let mended = if let Some((_, taken)) = problem.split_once("받을 수 없다. ").filter(|(_, rest)| rest.contains("부터 다시 매기고")) {
                let named = finding_ids(taken);
                text.replace(&named[0], named.last().unwrap())
            } else if problem.contains("그 행을 지운다") {
                let rows = finding_ids(&problem);
                rows.iter().fold(text.clone(), |text, id| {
                    let row = format!(r#"{{"id":"{id}","status":"resolved","evidence":"봤다"}}"#);
                    text.replace(&format!("{row},"), "").replace(&format!(",{row}"), "").replace(&row, "")
                })
            } else {
                return Err(format!("제출이 거절됐다: {problem}"));
            };
            item.write(&file, mended);
            if let Some(problem) = refusal(item)? {
                return Err(format!("고쳐 낸 제출도 거절됐다: {problem}"));
            }
        }
        let stage = match way {
            Some(Review::Verdict) => Some(STAGE_VERDICT),
            Some(Review::Compare) => Some(STAGE_COMPARE),
            _ => None,
        };
        let record = if way.is_some() { record(name).with_review(stage, "3f2a") } else { record(name) };
        let text = closed_text(&item.submitting(role, &file), way, name, &item.round(&file).text, &record);
        item.write(&file, text);
        Ok(())
    }

    fn develop(&mut self, name: &str, id: &str) -> Result<(), String> {
        let verifiable = self.verifiable;
        let item = self.item(id);
        let facts = item.facts();
        name_for_tickets(&parse_session_name(name)?, &[(id.to_string(), facts.tier.clone())]).map_err(|problems| problems.join("\n"))?;
        if let Some(problem) = gap_problem(&facts).map_err(said)? {
            return Err(problem);
        }
        let file = item.draw(SessionRole::Developer, name)?;
        item.fill_development(&file, verifiable);
        let work = item.work(SessionRole::Developer, &file);
        self.submit(SessionRole::Developer, &work, None, name)
    }

    fn design(&mut self, name: &str, id: &str) -> Result<(), String> {
        let item = self.item(id);
        let file = item.draw(SessionRole::Architect, name)?;
        let head = item.round(&file).text.lines().next().unwrap().to_string();
        item.write(&file, format!("{head}\n\n## 경계 실측\n- 봤다\n\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n"));
        let work = item.work(SessionRole::Architect, &file);
        self.submit(SessionRole::Architect, &work, None, name)
    }

    /// PM 이 판정 양식을 채워 티켓의 끝에 붙인다.
    fn decide(&mut self, id: &str, ordinal: Option<u64>) -> Result<(), String> {
        let unwanted = self.unwanted.clone();
        let item = self.item(id);
        let form = render_pm_review_disposition_template(&item.text, &item.rounds, ordinal, None).map_err(|error| error.message().to_string())?;
        let start = form.find("```").unwrap();
        let form = &form[start..=form.rfind("```").unwrap() + 2];
        let mut rejects = false;
        let filled: Vec<String> = form
            .lines()
            .map(|line| {
                if line.contains("\"decision\"") {
                    // 행 하나가 한 줄이거나 칸마다 한 줄이다.
                    rejects = ids_near(form, line).iter().any(|id| unwanted.contains(id));
                    let open = line.find("\"decision\"").unwrap() + line[line.find("\"decision\"").unwrap()..].find('<').unwrap();
                    let close = open + line[open..].find('>').unwrap();
                    let line = format!("{}{}{}", &line[..open], if rejects { "rejected" } else { "accepted" }, &line[close + 1..]);
                    let scope = if rejects { "" } else { "a/x.txt" };
                    return line.replace("\"reason\":\"\"", "\"reason\":\"맞다\"").replace("\"scope\":\"\"", &format!("\"scope\":\"{scope}\""));
                }
                line.to_string()
            })
            .collect();
        item.text.push_str(&format!("\n{}\n", filled.join("\n")));
        Ok(())
    }

    /// 보인 줄의 명령을 차례로 한다.
    fn follow(&mut self, item: &NextItem, fill: Fill) -> Result<(), String> {
        let commands: Vec<String> = item.text.split('`').skip(1).step_by(2).filter(|command| command.starts_with("pm ")).map(str::to_string).collect();
        if commands.is_empty() {
            return Err(format!("명령이 없다: {}", item.text));
        }
        for command in &commands {
            let words: Vec<&str> = command.split(' ').collect();
            match words[..] {
                ["pm", "session", "assign", name, target, ref rest @ ..] => match parse_session_name(name)?.role {
                    SessionRole::CodeReviewer => self.review(name, target, rest.contains(&"--design"), fill)?,
                    SessionRole::Developer => self.develop(name, target)?,
                    SessionRole::Architect => self.design(name, target)?,
                    _ => return Err(format!("모르는 이름: {command}")),
                },
                ["pm", "session", "submit", id, ..] => self.send(id),
                ["pm", "board", "edit", id, "--tier", tier] => self.tier(id, tier),
                ["pm", "board", "review", "disposition-template", "--ticket", id, ref rest @ ..] => self.decide(id, rest.get(1).map(|ordinal| ordinal.parse().unwrap()))?,
                _ => return Err(format!("모르는 명령: {command}")),
            }
        }
        Ok(())
    }

    /// PM 이 직접 고친 것을 낸다.
    fn send(&mut self, id: &str) {
        let item = self.item(id);
        item.text = with_submit_record(&item.text, &record("pm"));
    }

    fn tier(&mut self, id: &str, tier: &str) {
        let item = self.item(id);
        for old in ["normal", "pm-direct"] {
            item.text = item.text.replacen(&format!("\ntier: {old}\n"), &format!("\ntier: {tier}\n"), 1);
        }
    }

    /// 종결이 지적을 확인하고 끝낼 수 있는가. 확인 명령은 모두 성공한다.
    fn finish(&mut self) -> Result<(), String> {
        let left = |item: &Item| review_completion_problem(&item.text, &item.rounds).map_err(|error| error.message);
        if self.items.iter().map(&left).collect::<Result<Vec<_>, _>>()?.iter().any(Option::is_some) {
            for item in &mut self.items {
                let Some(template) = to_confirm(&item.text, &item.rounds).map_err(|error| format!("종결이 {} 의 확인을 거절한다: {error:?}", item.id))? else { continue };
                let rows: Vec<(u64, MachineConfirmation)> = template
                    .machine_rows
                    .iter()
                    .map(|(round, row)| (*round, MachineConfirmation { id: row.id.clone(), status: PM_REVIEW_CONFIRMATION_RESOLVED.into(), command: row.command.clone(), observed: format!("rc=0\n{}", row.expected), round: *round }))
                    .collect();
                if !rows.is_empty() {
                    item.text = merge_pm_review_confirmation_section(&item.text, &render_pm_review_confirmation_section(&rows), &item.rounds).map_err(|error| error.message)?.0;
                }
                if let Some(problem) = left(item)? {
                    return Err(format!("종결이 {} 를 끝내지 못한다: {problem}", item.id));
                }
            }
        }
        for item in &self.items {
            // 적은 지적은 모두 PM 이 정했고, 받아들인 것은 모두 풀렸다.
            let facts = item.facts();
            if facts.last_submitted(FIRST).is_none() {
                continue;
            }
            let open: Vec<String> = match parse_pm_review_accepted(&item.text, &facts.settled_rounds()) {
                Ok(found) => found.accepted.iter().map(|(finding, _)| finding.id.clone()).collect(),
                // 필수가 아닌 지적은 같은 Reviewer 가 다시 보고 통과했으면 정하지 않고 닫힌다. 풀렸다고 적은 것도 그렇다.
                Err(error) if error.code == ReviewErrorCode::Pending => finding_ids(&error.message).into_iter().filter(|id| item.has(&format!(r#""id":"{id}","class":"implementation-defect","severity":"must-fix""#)) && !item.has(&format!(r#""id":"{id}","status":"resolved""#))).collect(),
                Err(error) => return Err(format!("닫혔는데 {} 의 판정을 읽을 수 없다: {}", item.id, error.message)),
            };
            if !open.is_empty() {
                return Err(format!("확인하지 않은 지적이 있는데 닫힌다: {} {open:?}", item.id));
            }
            let unsent = |round: &&Round| round.role == FIRST && !round.pending && review_stage(&submit_records(&round.text)) != ReviewStage::Done;
            if let Some(round) = item.rounds.iter().find(unsent) {
                return Err(format!("내지 않은 {} 의 {} 가 있는데 닫힌다", item.id, round.file_name));
            }
        }
        Ok(())
    }
}

/// `line` 이 든 행의 지적 번호. 양식은 행마다 `id` 가 `decision` 앞에 있다.
fn ids_near(form: &str, line: &str) -> Vec<String> {
    let end = form.find(line).unwrap() + line.find("\"decision\"").unwrap();
    let start = form[..end].rfind("\"id\"").unwrap();
    form[start..end].split('"').filter(|word| word.starts_with("F-")).map(str::to_string).collect()
}

/// 걸음을 이어 갈 묶음 하나.
struct Path {
    world: World,
    /// 아직 고를 리뷰의 수.
    choices: usize,
    /// 보인 줄과 상관없이 바로 리뷰를 맡길 이름.
    beside: Option<&'static str>,
    steps: Vec<String>,
}

impl Path {
    /// 이 자리를 가리키는 값. 같은 자리는 한 번만 이어 간다.
    fn mark(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (self.choices, self.beside, self.world.verifiable, &self.world.unwanted).hash(&mut hasher);
        for item in &self.world.items {
            item.text.hash(&mut hasher);
            item.rounds.iter().for_each(|round| (&round.file_name, &round.text).hash(&mut hasher));
        }
        hasher.finish()
    }

    /// 보인 첫 명령을 하나 한다. 리뷰를 맡기는 차례면 고를 수 있는 것마다의 길이고, 닫히면 비어 있다.
    fn step(mut self) -> Result<Vec<Path>, (String, Vec<String>)> {
        let item = match self.beside {
            Some(_) => None,
            None => match self.shown() {
                // 닫을 수 있어도 PM 은 리뷰를 더 맡길 수 있다.
                Ok(None) if self.choices > 0 => {
                    self.beside = Some(FIRST);
                    return Ok(vec![self]);
                }
                Ok(None) => return Ok(Vec::new()),
                Ok(Some(item)) => {
                    self.steps.push(item.reason());
                    Some(item)
                }
                Err(problem) => return Err((problem, self.steps)),
            },
        };
        if self.steps.len() > STEPS {
            return Err(("끝나지 않는다".into(), self.steps));
        }
        if item.as_ref().is_some_and(|item| !item.text.contains("`pm session assign code-reviewer")) || self.choices == 0 {
            return match self.world.follow(item.as_ref().unwrap(), Fill::Resolve) {
                Ok(()) => Ok(vec![self]),
                Err(problem) => Err((problem, self.steps)),
            };
        }
        let mut found = Vec::new();
        // 마지막에 고르는 것은 앞의 두 번이 만든 자리를 다른 리뷰가 보는 것만이다.
        let (fills, thens) = if self.choices == 1 { (&LAST_FILLS[..], &THENS[..1]) } else { (&FILLS[..], &THENS[..]) };
        for &fill in fills {
            let mut world = self.world.clone();
            let done = match (&item, self.beside) {
                (Some(item), _) => world.follow(item, fill),
                (None, name) => {
                    // PM 이 따로 맡긴 것은 거절될 수 있다. 거절된 맡기기는 아무것도 쓰지 않는다.
                    if world.review(name.unwrap(), CLUSTER, false, fill).is_err() {
                        world = self.world.clone();
                    }
                    Ok(())
                }
            };
            let step = |then: Then| format!("({} {fill:?}, {then:?})", self.beside.unwrap_or("맡은 Reviewer"));
            let steps = |then: Then| self.steps.iter().cloned().chain([step(then)]).collect::<Vec<_>>();
            if let Err(problem) = done {
                return Err((problem, steps(Then::Nothing)));
            }
            for &then in thens {
                let mut path = Path { world: world.clone(), choices: self.choices - 1, beside: None, steps: steps(then) };
                match then {
                    Then::Nothing => {}
                    Then::Direct => path.world.tier("T-0001", "pm-direct"),
                    Then::DirectSent => {
                        path.world.tier("T-0001", "pm-direct");
                        path.world.send("T-0001");
                    }
                    Then::Redesign if path.world.design("architect", "T-0001").is_err() => continue,
                    Then::Fix if path.world.develop("developer", "T-0001").is_err() => continue,
                    Then::Redesign | Then::Fix => {}
                    Then::Beside | Then::Again if path.choices == 0 => continue,
                    Then::Beside => path.beside = Some(SECOND),
                    Then::Again => path.beside = Some(FIRST),
                }
                found.push(path);
            }
        }
        Ok(found)
    }

    /// 보인 첫 줄. 닫히면 None 이다.
    fn shown(&mut self) -> Result<Option<NextItem>, String> {
        let next = self.world.next()?;
        if next.closable {
            return self.world.finish().map(|()| None);
        }
        next.items.first().cloned().map(Some).ok_or("닫히지 않는데 할 일이 없다".into())
    }
}

/// 시작마다 `choices` 번까지 고른 모든 길을 끝까지 따라간다. 지난 자리의 수와, 닫히지 않은 길의 까닭과 걸음이다.
fn explore(choices: usize) -> (usize, Vec<String>) {
    let starts = STARTS.iter().map(|start| Path { world: World::new(*start), choices, beside: None, steps: vec![format!("{start:?}")] });
    let (paths, seen, failed) = (Mutex::new(starts.collect::<Vec<_>>()), Mutex::new(HashSet::new()), Mutex::new(Vec::new()));
    let working = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().unwrap().get() {
            scope.spawn(|| loop {
                let taken = {
                    let mut paths = paths.lock().unwrap();
                    let taken = paths.pop();
                    if taken.is_some() {
                        working.fetch_add(1, Ordering::SeqCst);
                    } else if working.load(Ordering::SeqCst) == 0 {
                        return;
                    }
                    taken
                };
                let Some(path) = taken else {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                };
                let steps = path.steps.clone();
                let next = std::panic::catch_unwind(AssertUnwindSafe(|| path.step())).unwrap_or_else(|panic| Err((format!("시험이 멈췄다: {:?}", panic.downcast_ref::<String>()), steps)));
                match next {
                    Ok(next) => {
                        let fresh: Vec<Path> = next.into_iter().map(|path| (path.mark(), path)).filter(|(mark, _)| seen.lock().unwrap().insert(*mark)).map(|(_, path)| path).collect();
                        paths.lock().unwrap().extend(fresh);
                    }
                    Err((problem, steps)) => failed.lock().unwrap().push(format!("{problem}\n    {}", steps.join("\n    "))),
                }
                working.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    let mut failed = failed.into_inner().unwrap();
    failed.sort_by_key(String::len);
    (seen.into_inner().unwrap().len(), failed)
}

#[test]
fn every_state_has_a_way_to_close() {
    let (states, failed) = explore(3);
    assert!(states > 10_000, "{states}");
    assert!(failed.is_empty(), "{}개의 길이 닫히지 않는다\n{}", failed.len(), failed.iter().take(5).cloned().collect::<Vec<_>>().join("\n\n"));
}
