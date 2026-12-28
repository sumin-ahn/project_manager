//! 프로젝트에 하나인 Reviewer 세션(T-1203) — 두 task 의 PM 이 한 대화에 리뷰를 맡기고, 차례로 받고, 자기 것만 거둔다.

use crate::common::saved::Stage;
use crate::session_review::decide;
use crate::session_support::{harness_at, object, text, write, SessionLab, BRANCH, CLUSTER, PM_SESSION, SLOT, TASK};
use pm_core::session_rules::{join_command, Mail, MailKind};
use pm_core::worktree_records::SessionRow;
use pm_infra::pool_store::{edit_records, Records};
use pm_infra::session_store::write_seen;
use std::path::PathBuf;

pub const OTHER: &str = "billing";
pub const OTHER_PM: &str = "bbbbbbbb-0000-4000-8000-000000000001";
const OTHER_CODEX_PM: &str = "019c0de0-8888-7000-8000-000000000001";
pub const OTHER_CLUSTER: &str = "C-rate";
const OTHER_SLOT: &str = "work/shop_2";
const USER_SESSION: &str = "cccccccc-0000-4000-8000-000000000001";
/// 구현 라운드에만 있는 글.
const SECRET: &str = "쿠폰 구현자의 설명";
const OTHER_SECRET: &str = "환율 구현자의 설명";
const REVIEW: &str = "T-0001/02-code-reviewer.md";
const OTHER_REVIEW: &str = "T-0003/02-code-reviewer.md";

/// 두 task 가 저마다의 작업 폴더에서 구현을 내어 리뷰를 맡길 수 있는 홈. `main` 은 T-0001(C-coupon, a/x.txt), `billing` 은 T-0003(C-rate, b/y.txt)이다.
pub struct Two {
    pub lab: SessionLab,
    other_pm: &'static str,
}

impl Two {
    pub fn new(tag: &str) -> Two {
        Two::of("claude", tag)
    }

    pub fn of(harness: &str, tag: &str) -> Two {
        static STAGES: [Stage<()>; 4] = [const { Stage::new() }; 4];
        Two::staged(&STAGES[harness_at(harness)], harness, tag, || (Two::built(harness, tag), ())).0
    }

    fn staged<T: Clone>(stage: &Stage<T>, harness: &str, tag: &str, build: impl FnOnce() -> (Two, T)) -> (Two, T) {
        let build = || {
            let (two, value) = build();
            (two.lab, value)
        };
        let (lab, value) = SessionLab::staged(stage, harness, tag, build);
        (Two::at(harness, lab), value)
    }

    fn at(harness: &str, lab: SessionLab) -> Two {
        Two { lab, other_pm: if harness == "codex" { OTHER_CODEX_PM } else { OTHER_PM } }
    }

    fn built(harness: &str, tag: &str) -> Two {
        let two = Two::at(harness, SessionLab::of(harness, tag));
        let lab = &two.lab;
        lab.cluster(&["T-0001"]);
        let ticket = std::fs::read_to_string(lab.board().join("tickets/claimed/T-0001-x.md")).unwrap();
        let ticket = ticket.replace("T-0001", "T-0003").replace(&format!("t@t/{TASK}"), &format!("t@t/{OTHER}")).replace(CLUSTER, OTHER_CLUSTER).replace("a/x.txt", "b/y.txt");
        write(&lab.board().join("tickets/claimed/T-0003-x.md"), &ticket);
        write(&two.cluster_file(), &format!("---\nid: {OTHER_CLUSTER}\ntickets:\n- T-0003\nbase_branch: main\nbranch: task/rate\nstatus: open\n---\n"));
        lab.commit_board("두 묶음");
        lab.pm(None, &["config", "task", "new", OTHER]).ok();
        lab.pm(None, &["config", "worktree", "add", "shop", "--user-ack", "shop"]).ok();
        lab.pm(None, &["config", "alloc", "shop", "--task", OTHER, "--branch", "task/rate", "--from", "main"]).ok();
        lab.open_pm();
        lab.shell(two.other_pm, &format!("pm bootstrap --task {OTHER}")).ok();
        two.develop(lab.pm_session, "T-0001", &lab.slot().join("a/x.txt"), SECRET);
        two.develop(two.other_pm, "T-0003", &two.other_slot().join("b/y.txt"), OTHER_SECRET);
        two
    }

    fn cluster_file(&self) -> PathBuf {
        self.lab.board().join(format!("tickets/clusters/{OTHER_CLUSTER}.md"))
    }

    pub fn other_slot(&self) -> PathBuf {
        self.lab.slots.slot(OTHER_SLOT)
    }

    fn develop(&self, pm: &str, ticket: &str, file: &std::path::Path, words: &str) {
        self.lab.shell(pm, &format!("pm session assign developer {ticket} '구현한다'")).ok();
        let session = self.join();
        self.lab.edit(&session, file, &format!("{ticket}\n")).ok();
        self.lab.fill_round(&session, &format!("{ticket}/01-developer.md"), words);
        self.lab.shell(&session, "pm session submit").ok();
    }

    /// 방금 뜬 세션이 등록한다. 그 번호다.
    pub fn join(&self) -> String {
        self.join_shown().0
    }

    fn join_shown(&self) -> (String, String) {
        let row = self.lab.records().sessions.into_iter().find(|row| row.session.is_empty()).expect("등록하지 않은 세션");
        let session = self.lab.launched();
        let shown = self.lab.shell(&session, &join_command(&row.name, &row.task)).ok();
        (session, shown)
    }

    pub fn assign(&self, pm: &str, cluster: &str, words: &str) -> String {
        self.lab.shell(pm, &format!("pm session assign code-reviewer {cluster} '{words}'")).ok()
    }

    /// `main` 의 리뷰를 맡아 등록한 Reviewer.
    pub fn reviewing(tag: &str) -> (Two, String) {
        static STAGE: Stage<String> = Stage::new();
        Two::staged(&STAGE, "claude", tag, || {
            let two = Two::new(tag);
            two.assign(PM_SESSION, CLUSTER, "쿠폰을 본다");
            let reviewer = two.join();
            (two, reviewer)
        })
    }

    /// `both` 까지 한 홈과 Reviewer.
    pub fn with_both(harness: &str, tag: &str) -> (Two, String) {
        static STAGES: [Stage<String>; 4] = [const { Stage::new() }; 4];
        Two::staged(&STAGES[harness_at(harness)], harness, tag, || {
            let two = Two::of(harness, tag);
            let (reviewer, _) = two.both();
            (two, reviewer)
        })
    }

    /// `main` 이 먼저, `billing` 이 뒤에 맡긴 Reviewer. 앞의 것으로 등록했다.
    pub fn both(&self) -> (String, String) {
        self.assign(self.lab.pm_session, CLUSTER, "쿠폰을 본다");
        let reviewer = self.join();
        let out = self.assign(self.other_pm, OTHER_CLUSTER, "환율을 본다");
        (reviewer, out)
    }

    /// 통과 판정을 쓰고 대조까지 낸다. 끝의 출력이다.
    fn finish(&self, session: &str, round: &str) -> String {
        self.lab.write_review(session, round, &[], &[]);
        self.lab.submit_review(session).1
    }

    fn reviewer(&self) -> SessionRow {
        self.lab.row("code-reviewer")
    }

    fn targets(&self) -> Vec<String> {
        self.lab.records().named("", "code-reviewer").map(|row| row.work.iter().map(|work| work.target().to_string()).collect()).unwrap_or_default()
    }

    fn change<T>(&self, change: impl FnOnce(&mut Records) -> T) -> T {
        edit_records(&self.lab.engine_home(), |records| Ok(change(records))).unwrap()
    }

    /// `main` 이 잡은 티켓을 치운다. task 끝내기는 잡은 티켓이 없을 때만 리뷰를 본다. 치운 것을 돌려준다.
    fn take_tickets(&self) -> Vec<(PathBuf, String)> {
        let taken = ["T-0001-x.md", "T-0002-x.md"].map(|name| self.lab.board().join("tickets/claimed").join(name));
        taken.into_iter().map(|path| (path.clone(), std::fs::read_to_string(&path).unwrap())).inspect(|(path, _)| std::fs::remove_file(path).unwrap()).collect()
    }

    /// `main` 의 끝내기가 거절된 글. 대여 기록과 task 의 폴더는 그대로다. 치운 티켓은 되돌려 놓는다.
    fn task_not_ended(&self) -> String {
        let taken = self.take_tickets();
        self.lab.pm(None, &["config", "task", "close", TASK]).ok();
        let folder = self.lab.home.join(format!(".project_manager/.local/tasks/{TASK}"));
        let before = (self.lab.slots.leases(), folder.exists());
        let refused = self.lab.pm(None, &["config", "task", "end", TASK]).exits(1);
        assert_eq!((self.lab.slots.leases(), folder.exists()), before);
        taken.iter().for_each(|(path, text)| write(path, text));
        refused
    }

    /// 그 task 의 PM 이 받은 편지.
    pub fn to_pm(&self, task: &str) -> Vec<Mail> {
        let id = self.lab.records().named(task, "pm").unwrap().id;
        self.lab.mails().into_iter().filter(|mail| mail.to == id).collect()
    }

    /// 그 task 의 PM 이 리뷰에 대해 받은 편지. Developer 의 것은 뺀다.
    fn about_reviews(&self, task: &str) -> Vec<Mail> {
        self.to_pm(task).into_iter().filter(|mail| mail.from_name != "developer").collect()
    }
}

/// `기다리는 리뷰` 줄의 값. 줄이 없으면 빈 글이다.
fn waiting_line(shown: &str) -> &str {
    shown.lines().find_map(|line| line.trim_start().strip_prefix("기다리는 리뷰")).unwrap_or_default().trim()
}

/// 두 task 의 PM 이 차례로 맡기면 한 대화가 받고, 결과는 저마다에게만 간다. Developer 는 task 마다 따로다.
#[test]
fn two_tasks_share_one_reviewer() {
    let two = Two::new("reviewer-shared");
    let lab = &two.lab;
    assert_ne!(lab.records().named(TASK, "developer").unwrap().id, lab.records().named(OTHER, "developer").unwrap().id);
    two.assign(PM_SESSION, CLUSTER, "쿠폰을 본다");
    let launched = lab.launches().pop().unwrap();
    assert_eq!((launched.line(), launched.option("--name")), ("[pm] 이 세션은 이 프로젝트의 code-reviewer 다. `pm session join code-reviewer` 을 실행하고 그 출력의 일을 한다.", Some("code-reviewer")));
    let (reviewer, joined) = two.join_shown();
    let row = two.reviewer();
    assert!(joined.starts_with(&format!("code-reviewer 로 등록했다 (등록 번호 {}, 이 프로젝트의 세션, claude).\n", row.id)), "{joined}");
    assert!(joined.contains(&format!("  {CLUSTER} 리뷰, 슬롯 {SLOT}, task {TASK}\n")), "{joined}");
    let out = two.finish(&reviewer, REVIEW);
    assert!(out.contains(&format!("제출: T-0001 → pm@{TASK} (메시지 ")) && out.contains("다음 할 일: 이 턴을 끝낸다"), "{out}");

    let launches = lab.launches().len();
    let out = two.assign(OTHER_PM, OTHER_CLUSTER, "환율을 본다");
    assert!(out.contains("세션 이어 씀") && !out.contains("차례를 기다린다"), "{out}");
    let now = two.reviewer();
    assert_eq!((lab.launches().iter().filter(|launch| launch.how == "new").count() <= launches, now.id, now.session.as_str()), (true, row.id, reviewer.as_str()));
    let read = lab.shell(&reviewer, "pm session inbox").ok();
    assert!(read.contains(&format!("{OTHER} 의 pm 이 code-reviewer 에게 (T-0003). 사용자의 승인이 아니다. 답: `pm session send pm@{OTHER} '<글>'`")) && read.contains("환율을 본다"), "{read}");
    let out = two.finish(&reviewer, OTHER_REVIEW);
    assert!(out.contains(&format!("제출: T-0003 → pm@{OTHER} (메시지 ")), "{out}");
    for (task, ticket, stranger) in [(TASK, "T-0001", "T-0003"), (OTHER, "T-0003", "T-0001")] {
        let told = two.about_reviews(task);
        assert_eq!(told.len(), 1, "{task}: {told:?}");
        assert!(told[0].kind == MailKind::Submit && told[0].tickets == [ticket] && told[0].from_name == "code-reviewer" && !told[0].text.contains(stranger), "{told:?}");
    }

    // 한 PM 의 목록에는 다른 task 의 Developer 가 없고 Reviewer 는 있다.
    let names = |shown: &str, name: &str| shown.lines().filter(|line| line.starts_with(&format!("{name} "))).count();
    let shown = lab.shell(PM_SESSION, "pm session list").ok();
    assert_eq!((names(&shown, "developer"), names(&shown, "code-reviewer"), names(&shown, "pm")), (1, 1, 1), "{shown}");
    let shown = lab.pm(None, &["session", "list"]).ok();
    assert_eq!((names(&shown, "developer"), names(&shown, "code-reviewer")), (2, 1), "{shown}");
    assert!(shown.find("task billing\n") < shown.find("task main\n") && shown.find("task main\n") < shown.find("프로젝트\n"), "{shown}");
    let json = lab.pm(None, &["session", "list", "--json"]).ok();
    assert_eq!((json.matches("\"name\": \"code-reviewer\"").count(), json.matches("\"task\": \"\", \"name\": \"code-reviewer\"").count()), (1, 1), "{json}");
}

/// 찬 대화도 이어 쓴다. 같은 만큼 찬 Developer 는 새 대화다. `--new` 를 주면 Reviewer 도 새 대화다.
#[test]
fn a_full_conversation_goes_on() {
    let (two, reviewer) = Two::reviewing("reviewer-full");
    let lab = &two.lab;
    two.finish(&reviewer, REVIEW);
    let full = |session: &str| write_seen(&lab.engine_home(), session, Some(95), None, None).unwrap();
    full(&reviewer);
    let out = two.assign(OTHER_PM, OTHER_CLUSTER, "환율을 본다");
    assert!(out.contains("세션 이어 씀 (claude fable, 대화 95%)") && two.reviewer().session == reviewer, "{out}");
    lab.shell(&reviewer, "pm session inbox").ok();
    two.finish(&reviewer, OTHER_REVIEW);

    let developer = lab.row("developer").session;
    lab.cluster(&["T-0001", "T-0002"]);
    lab.commit_board("티켓 둘");
    full(&developer);
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0002 '둘째'").ok();
    assert!(out.contains("세션 새 대화로 바꿈"), "{out}");

    full(&reviewer);
    let id = two.reviewer().id;
    let out = lab.shell(OTHER_PM, &format!("pm session assign code-reviewer {OTHER_CLUSTER} '다시 본다' --new")).ok();
    assert!(out.contains("세션 새 대화로 바꿈") && out.contains("앞 대화 95%"), "{out}");
    assert_eq!((two.reviewer().id, two.reviewer().session.as_str()), (id, ""));
}

/// 앞 리뷰를 하는 동안 뒤 리뷰는 이름만 보이고, 앞의 것을 내면 뒤의 내용이 이어진다. 앞의 판정은 뒤의 구현 라운드를 열지 않는다.
#[test]
fn reviews_are_done_in_turn() {
    let (two, reviewer) = Two::reviewing("reviewer-turns");
    let lab = &two.lab;
    // 오래 멈췄다고 이미 알린 뒤다. 다시 알리지 않으므로 맡긴 출력이 말한다.
    two.change(|records| records.named_mut("", "code-reviewer").unwrap().work[0].notice = Some("stalled".into()));
    let out = two.assign(OTHER_PM, OTHER_CLUSTER, "환율을 본다");
    assert!(out.contains(&format!("  차례를 기다린다. 앞에 맡은 리뷰: {CLUSTER} ({TASK}). 오래 움직임이 없다\n")), "{out}");
    assert_eq!(two.reviewer().work[1].notice.as_deref(), Some("stalled"), "세션 하나의 멈춤은 한 번만 알린다");

    let waits = |shown: &str| {
        for part in ["환율을 본다", OTHER_SECRET, "rounds/T-0003", OTHER_SLOT] {
            assert!(!shown.contains(part), "{part}\n{shown}");
        }
        assert!(waiting_line(shown) == format!("{OTHER_CLUSTER} ({OTHER})") && shown.contains(&format!("`pm session submit {CLUSTER}`")), "{shown}");
    };
    let read = lab.shell(&reviewer, "pm session inbox").ok();
    waits(&read);
    assert!(read.contains(&format!("  {OTHER_CLUSTER} 리뷰는 차례를 기다린다. 지금 리뷰를 내면 그 출력에 이어서 나온다\n")), "{read}");
    waits(&lab.shell(&reviewer, "pm session").ok());
    waits(&lab.shell(&reviewer, "pm session join code-reviewer").ok());
    let listed = lab.shell(PM_SESSION, "pm session list").ok();
    let line = listed.lines().find(|line| line.starts_with("code-reviewer ")).unwrap_or_default();
    let places = [format!("{CLUSTER} 리뷰 ("), format!("분, {TASK}), {OTHER_CLUSTER} 리뷰 기다림 ("), format!("분, {OTHER})")].map(|part| line.find(&part));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{listed}");
    // 전체 시험의 기록은 지금 리뷰의 슬롯에서 찾는다.
    let checked = lab.shell(&reviewer, "pm board regression check").ok();
    assert!(checked.contains("통과"), "{checked}");

    lab.write_review(&reviewer, REVIEW, &[], &[]);
    let verdict = lab.shell(&reviewer, "pm session submit").ok();
    assert!(verdict.contains(SECRET) && !verdict.contains(OTHER_SECRET), "{verdict}");
    let command = object(&[("command", text(&format!("cat {}", lab.round("T-0003/01-developer.md").display())))]);
    assert!(lab.blocked(&reviewer, "Bash", command, false).is_some_and(|denied| denied.contains("판정을 낸 뒤에 연다")));
    assert!(!lab.shell(&reviewer, "pm board show T-0003").ok().contains(OTHER_SECRET));

    lab.compare_lessons(&reviewer);
    let out = lab.shell(&reviewer, "pm session submit").ok();
    let (done, next) = out.split_once("다음 리뷰\n").unwrap_or_else(|| panic!("{out}"));
    assert!(done.contains(&format!("제출: T-0001 → pm@{TASK}")) && !done.contains("T-0003"), "{done}");
    let slot = two.other_slot().display().to_string().replace('\\', "/");
    for part in ["환율을 본다\n", &format!("  {OTHER_CLUSTER} 리뷰, 슬롯 {OTHER_SLOT}, task {OTHER}\n"), &format!("  범위: git -C {slot} diff "), "=== .project_manager/board/tickets/rounds/T-0003/02-code-reviewer.md", &format!("`pm session submit {OTHER_CLUSTER}`")] {
        assert!(next.contains(part), "{part}\n{next}");
    }
    assert!(!out.contains(OTHER_SECRET) && !out.contains("이 턴을 끝낸다") && !next.contains("기다리는 리뷰"), "{out}");
    assert_eq!(two.reviewer().work[0].notice, None, "앞 리뷰의 멈춤은 끝났다");
    assert!(two.about_reviews(OTHER).is_empty(), "{:?}", two.about_reviews(OTHER));

    // 뒤 리뷰를 적어 먼저 낼 수 있다. 하던 리뷰는 그대로다.
    two.assign(PM_SESSION, CLUSTER, "다시 본다");
    lab.write_review(&reviewer, "T-0001/03-code-reviewer.md", &[], &[]);
    let out = lab.shell(&reviewer, &format!("pm session submit {CLUSTER}")).ok();
    assert!(out.contains(&format!("제출: T-0001 → pm@{TASK}")) && !out.contains("다음 리뷰") && !out.contains("이 턴을 끝낸다"), "{out}");
    assert_eq!(two.targets(), [OTHER_CLUSTER]);

    // 낸 리뷰를 맡긴 편지는 일로 보이지 않는다. 이어서 보인 리뷰의 편지는 읽은 것이다.
    let read = lab.shell(&reviewer, "pm session inbox").ok();
    assert!(read.contains("이미 냈거나 거둔 리뷰다") && !read.contains("다시 본다"), "{read}");
    two.assign(PM_SESSION, CLUSTER, "한 번 더 본다");
    let out = two.finish(&reviewer, OTHER_REVIEW);
    assert!(out.split_once("다음 리뷰\n").is_some_and(|(_, next)| next.contains("한 번 더 본다")), "{out}");
    let read = lab.shell(&reviewer, "pm session inbox").ok();
    assert!(read.contains("새 메시지 없음") && !read.contains("한 번 더 본다"), "{read}");
}

/// 맡긴 뒤에 PM 이 더 보낸 글은 앞 대화가 읽었어도 새 대화의 등록에 나온다. `--new` 와 닫힌 세션을 이어받는 길이 같다. 낸 리뷰를 맡긴 글은 나오지 않고,
/// 같은 대화의 다시 등록과 다른 역할의 이어받기는 되풀이하지 않는다.
#[test]
fn a_new_conversation_sees_what_was_told_since() {
    let (two, reviewer) = Two::with_both("claude", "reviewer-told");
    let lab = &two.lab;
    lab.shell(&reviewer, "pm session inbox").ok();
    lab.write_review(&reviewer, OTHER_REVIEW, &[], &[]);
    lab.shell(&reviewer, &format!("pm session submit {OTHER_CLUSTER}")).ok();
    let round = lab.round(OTHER_REVIEW);
    let text = std::fs::read_to_string(&round).unwrap();
    lab.edit(&reviewer, &round, &text.replace("<맞음|틀림>, <까닭>", "맞음")).ok();
    lab.shell(&reviewer, &format!("pm session submit {OTHER_CLUSTER}")).ok();
    assert_eq!(two.targets(), [CLUSTER]);
    let told = "빈 칸은 사용자가 정한 것이다";
    lab.shell(PM_SESSION, &format!("pm session send code-reviewer '{told}'")).ok();
    assert!(lab.shell(&reviewer, "pm session inbox").ok().contains(told));
    let again = |session: &str| lab.shell(session, "pm session join code-reviewer").ok();
    assert!(!again(&reviewer).contains(told));

    lab.set_status(&reviewer, Some("idle"));
    let out = lab.shell(OTHER_PM, &format!("pm session assign code-reviewer {OTHER_CLUSTER} '또 본다' --new")).ok();
    assert!(out.contains("세션 새 대화로 바꿈"), "{out}");
    let (fresh, joined) = two.join_shown();
    let heard = |shown: &str| {
        assert!(shown.matches(told).count() == 1 && shown.contains("쿠폰을 본다"), "{shown}");
        assert!(!shown.contains("환율을 본다") && !shown.contains("또 본다") && !shown.contains(OTHER_SECRET), "{shown}");
    };
    assert_ne!(fresh, reviewer);
    heard(&joined);
    assert!(!again(&fresh).contains(told) && lab.shell(&fresh, "pm session inbox").ok().contains("새 메시지 없음"));

    lab.set_status(&fresh, None);
    heard(&again(USER_SESSION));
    assert!(!again(USER_SESSION).contains(told));
    assert_eq!(two.targets(), [CLUSTER, OTHER_CLUSTER]);

    let (lab, developer) = SessionLab::developing("claude", "developer-told");
    lab.shell(PM_SESSION, &format!("pm session send developer '{told}'")).ok();
    assert!(lab.shell(&developer, "pm session inbox").ok().contains(told));
    lab.set_status(&developer, None);
    let joined = lab.shell(USER_SESSION, &format!("pm session join developer --task {TASK}")).ok();
    assert!(joined.contains("T-0001 구현") && !joined.contains(told), "{joined}");
}

/// 대화를 바꿔도 다른 task 의 리뷰를 잃지 않는다. 실패한 대화를 거두기가 다시 깨우지 않고, 일하는 중인 대화는 바꾸지 않는다.
#[test]
fn a_new_conversation_takes_over_the_reviews() {
    let (two, reviewer) = Two::with_both("codex", "reviewer-new");
    let lab = &two.lab;
    let id = two.reviewer().id;
    let turn = |running: bool, error: &str| write(&pm_infra::paths::session_file(&lab.engine_home(), id, "turn"), &format!("{{\"running\": {running}, \"error\": {error}}}"));
    // 읽지 않은 편지가 없는 실패한 대화다.
    two.change(|records| {
        let row = records.named_mut("", "code-reviewer").unwrap();
        (row.read_to, row.woke_to) = (row.mail_to, row.mail_to);
    });
    turn(true, "null");
    let lock = pm_infra::paths::session_file(&lab.engine_home(), id, "turn.lock");
    let running = pm_infra::fs::try_hold(&lock).unwrap().expect("도는 턴");
    let state = || (lab.mails().len(), lab.slots.git(&lab.board(), &["status", "--porcelain"]), lab.slots.board_commits(), two.reviewer());
    lab.shell(lab.pm_session, "pm session end code-reviewer --force").ok();
    let before = state();
    let refused = lab.shell(lab.pm_session, &format!("pm session assign code-reviewer {CLUSTER} '새로 본다' --new")).exits(1);
    assert!(refused.contains("code-reviewer 를 새 대화로 바꿀 수 없다.") && refused.contains("`--new` 없이 맡기면 같은 대화가 차례로 본다"), "{refused}");
    assert_eq!(state(), before);
    lab.shell(lab.pm_session, &format!("pm session assign code-reviewer {CLUSTER} '새로 본다'")).ok();
    two.change(|records| {
        let row = records.named_mut("", "code-reviewer").unwrap();
        (row.read_to, row.woke_to) = (row.mail_to, row.mail_to);
    });

    drop(running);
    lab.until("턴의 잠금이 풀림", || !pm_infra::fs::lock_is_held(&lock).unwrap());
    turn(false, "\"context limit\"");
    let out = lab.shell(lab.pm_session, "pm session end code-reviewer --force").ok();
    assert!(out.contains(&format!("거둠: {CLUSTER} 의 리뷰. 라운드는 남아 있다\n세션은 그대로다. 남은 리뷰: {OTHER_CLUSTER} ({OTHER}). 이 대화를 더 쓸 수 없으면 다시 맡길 때 `--new` 를 붙인다.")), "{out}");
    let row = two.reviewer();
    assert!(row.mail_to <= row.woke_to.max(row.read_to), "실패한 대화를 다시 돌리지 않는다: {row:?}");
    let out = lab.shell(lab.pm_session, &format!("pm session assign code-reviewer {CLUSTER} '새로 본다' --new")).ok();
    assert!(out.contains("세션 새 대화로 바꿈") && out.contains(&format!("앞에 맡은 리뷰: {OTHER_CLUSTER} ({OTHER})")), "{out}");
    let (fresh, joined) = two.join_shown();
    assert_ne!(fresh, reviewer);
    assert!(joined.contains("환율을 본다") && joined.contains(&format!("{OTHER_CLUSTER} 리뷰, 슬롯 {OTHER_SLOT}")) && !joined.contains("새로 본다"), "{joined}");
    assert_eq!(waiting_line(&joined), format!("{CLUSTER} ({TASK})"), "{joined}");
    assert_eq!((two.reviewer().id, two.targets()), (id, vec![OTHER_CLUSTER.to_string(), CLUSTER.to_string()]));
}

/// 진행 중인 다른 묶음이 같은 파일이나 모듈을 고치면 한 줄이 보인다. 겹치지 않거나 끝난 묶음은 나오지 않고, 견주지 못해도 리뷰는 이어진다.
#[test]
fn a_review_sees_what_other_clusters_change() {
    let (two, reviewer) = Two::reviewing("reviewer-overlap");
    let lab = &two.lab;
    let look = || {
        let shown = lab.shell(&reviewer, "pm session join code-reviewer").ok();
        assert!(shown.contains("  범위: git -C ") && shown.contains("쿠폰을 본다") && !shown.contains("T-0003"), "{shown}");
        shown.lines().filter(|line| line.contains("겹치는 묶음")).map(str::to_string).collect::<Vec<_>>()
    };
    assert_eq!(look(), Vec::<String>::new());
    let range = format!("git -C {} diff main...task/rate", two.other_slot().display().to_string().replace('\\', "/"));
    let editing = |files: &[&str]| two.change(|records| records.leases.iter_mut().find(|lease| lease.slot == OTHER_SLOT).unwrap().editing = files.iter().map(|file| (file.to_string(), 99)).collect());
    editing(&["a/x.txt"]);
    assert_eq!(look(), [format!("  겹치는 묶음: {OTHER_CLUSTER} ({OTHER}) 도 a/x.txt 를 고친다: {range} (고치는 중)")]);
    editing(&[]);
    // 같은 모듈의 다른 파일.
    let commit = |file: &str| {
        write(&two.other_slot().join(file), "환율\n");
        lab.slots.git(&two.other_slot(), &["add", "-A"]);
        lab.slots.git(&two.other_slot(), &["commit", "-q", "-m", file]);
    };
    commit("a/z.txt");
    assert_eq!(look(), Vec::<String>::new());
    lab.module("order", &["a/**"], &[], "git --version");
    assert_eq!(look(), [format!("  겹치는 묶음: {OTHER_CLUSTER} ({OTHER}) 도 order 모듈을 고친다: {range}")]);
    commit("a/x.txt");
    let same = [format!("  겹치는 묶음: {OTHER_CLUSTER} ({OTHER}) 도 a/x.txt 를 고친다: {range}")];
    assert_eq!(look(), same);

    let record = std::fs::read_to_string(two.cluster_file()).unwrap();
    write(&two.cluster_file(), &record.replace("status: open", "status: closed"));
    assert_eq!(look(), Vec::<String>::new(), "닫은 묶음");
    write(&two.cluster_file(), &record.replace("base_branch: main", "base_branch: gone"));
    let unknown = look();
    assert!(unknown.len() == 1 && unknown[0].starts_with(&format!("  겹치는 묶음: {OTHER_CLUSTER} ({OTHER}) 는 견주지 못했다. ")), "{unknown:?}");
    write(&two.cluster_file(), &record);
    // 이미 합친 묶음.
    let main = lab.slots.git(&two.other_slot(), &["rev-parse", "main"]);
    lab.slots.git(&two.other_slot(), &["update-ref", "refs/heads/main", "refs/heads/task/rate"]);
    assert_eq!(look(), Vec::<String>::new(), "합친 묶음");
    lab.slots.git(&two.other_slot(), &["update-ref", "refs/heads/main", main.trim()]);
    assert_eq!(look(), same);
    two.change(|records| {
        let lease = records.leases.iter_mut().find(|lease| lease.slot == OTHER_SLOT).unwrap();
        (lease.state, lease.session) = ("idle".into(), String::new());
    });
    assert_eq!(look(), Vec::<String>::new(), "돌려준 작업 폴더");
}

/// 설계의 리뷰는 코드가 아직 없으므로 티켓의 `touches` 로 견준다.
#[test]
fn a_design_review_compares_the_touches() {
    let two = Two::new("reviewer-overlap-design");
    let lab = &two.lab;
    lab.shell(PM_SESSION, "pm session assign architect T-0001 '설계한다'").ok();
    let architect = two.join();
    let round = "T-0001/02-architect.md";
    let head = std::fs::read_to_string(lab.round(round)).unwrap().lines().next().unwrap().to_string();
    lab.edit(&architect, &lab.round(round), &format!("{head}\n\n## 경계 실측\n- 봤다\n\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n")).ok();
    lab.shell(&architect, "pm session submit").ok();
    write(&two.other_slot().join("a/x.txt"), "환율\n");
    lab.slots.git(&two.other_slot(), &["commit", "-q", "-am", "같은 파일"]);
    lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '설계를 본다'").ok();
    let (reviewer, joined) = two.join_shown();
    assert!(joined.contains("  설계: ") && joined.contains(&format!("  겹치는 묶음: {OTHER_CLUSTER} ({OTHER}) 도 a/x.txt 를 고친다: ")), "{joined}");
    // 읽지 못하는 묶음 기록은 까닭 한 줄이고 리뷰는 이어진다.
    write(&two.cluster_file(), "---\nid: [\n");
    let shown = lab.shell(&reviewer, "pm session join code-reviewer").ok();
    let unread = shown.lines().find(|line| line.contains("겹치는 묶음")).unwrap_or_default();
    assert!(shown.contains("설계를 본다") && unread.starts_with("  겹치는 묶음: 알 수 없다. ") && unread.contains(&format!("{OTHER_CLUSTER}.md")), "{shown}");
}

/// 열린 리뷰가 있는 task 는 끝나지 않는다. 리뷰를 낸 뒤 끝내도 Reviewer 와 그 대화는 남고, 이름을 바꾼 task 의 PM 도 결과를 받는다.
#[test]
fn the_reviewer_outlives_its_tasks() {
    let (two, reviewer) = Two::reviewing("reviewer-outlives");
    let lab = &two.lab;
    let id = two.reviewer().id;
    lab.shell(PM_SESSION, "pm session end developer").ok();
    let refused = two.task_not_ended();
    assert!(refused.contains(&format!("맡긴 리뷰가 끝나지 않았음: {CLUSTER} (code-reviewer). 기다리거나 먼저 거둔다: `pm session end code-reviewer --task {TASK} --force`")), "{refused}");
    let out = two.finish(&reviewer, REVIEW);
    assert!(out.contains(&format!("제출: T-0001 → pm@{TASK}")), "{out}");
    two.take_tickets();
    lab.pm(None, &["config", "task", "end", TASK]).ok();
    assert!(lab.records().named(TASK, "pm").is_none());
    let row = two.reviewer();
    assert_eq!((row.id, row.session.as_str(), row.task.as_str()), (id, reviewer.as_str(), ""));

    two.assign(OTHER_PM, OTHER_CLUSTER, "환율을 본다");
    lab.shell(&reviewer, "pm session inbox").ok();
    let renamed = lab.shell(OTHER_PM, &format!("pm config task rename {OTHER} payment"));
    renamed.ok();
    assert_eq!((two.reviewer().id, two.reviewer().session.as_str()), (id, reviewer.as_str()));
    let out = two.finish(&reviewer, OTHER_REVIEW);
    assert!(out.contains("제출: T-0003 → pm@payment (메시지 "), "{out}");
    let told = two.about_reviews("payment");
    assert!(told.len() == 1 && told[0].kind == MailKind::Submit && told[0].tickets == ["T-0003"], "{told:?}");
}

/// 표 7. PM 은 자기 task 의 리뷰만 거둔다. 모두 끝내는 것은 사용자의 터미널이고, 맡긴 PM 마다 자기 것만 적힌 편지가 간다.
#[test]
fn a_pm_withdraws_only_its_own_reviews() {
    let (two, reviewer) = Two::with_both("claude", "reviewer-withdraw");
    let lab = &two.lab;
    let id = two.reviewer().id;
    let refused = lab.shell(PM_SESSION, "pm session end code-reviewer").exits(1);
    assert!(refused.contains(&format!("code-reviewer 에 이 task 가 맡긴 리뷰가 열려 있다 ({CLUSTER}). 거두려면 `pm session end code-reviewer --force`. 다른 task 의 리뷰가 있어 세션은 남는다: {OTHER_CLUSTER} ({OTHER})")), "{refused}");
    let round = std::fs::read_to_string(lab.round(OTHER_REVIEW)).unwrap();
    // 하던 리뷰에서 되물은 표시는 남은 리뷰의 것이 아니다.
    two.change(|records| records.named_mut("", "code-reviewer").unwrap().work.iter_mut().for_each(|work| work.notice = Some("asked".into())));
    lab.shell(PM_SESSION, "pm session end code-reviewer --force").ok();
    let row = two.reviewer();
    assert_eq!(row.work[0].notice, None);
    assert_eq!((row.id, row.session.as_str(), two.targets()), (id, reviewer.as_str(), vec![OTHER_CLUSTER.to_string()]));
    assert_eq!(std::fs::read_to_string(lab.round(OTHER_REVIEW)).unwrap(), round);
    assert!(lab.round(REVIEW).exists() && two.about_reviews(OTHER).is_empty());
    let read = lab.shell(&reviewer, "pm session inbox").ok();
    assert!(read.contains(&format!("{CLUSTER} 의 리뷰를 거뒀다. 더 보지 않는다. 지금 할 리뷰는 `pm session join code-reviewer` 가 보인다")), "{read}");
    for option in ["", " --force"] {
        let refused = lab.shell(PM_SESSION, &format!("pm session end code-reviewer{option}")).exits(1);
        assert!(refused.contains(&format!("이 task 가 맡긴 리뷰가 없고 다른 task 의 리뷰가 있다: {OTHER_CLUSTER} ({OTHER}). 그 리뷰를 낸 뒤에 끝낸다")), "{refused}");
    }
    assert_eq!(two.targets(), [OTHER_CLUSTER]);

    // 자기 것만 있으면 세션이 끝난다.
    let refused = lab.shell(OTHER_PM, "pm session end code-reviewer").exits(1);
    assert!(refused.contains(&format!("code-reviewer 에 열린 일이 있다 ({OTHER_CLUSTER}). 그래도 끝내려면 `pm session end code-reviewer --force`")), "{refused}");
    let out = lab.shell(OTHER_PM, "pm session end code-reviewer --force").ok();
    assert!(out.starts_with("끝냄: code-reviewer") && lab.records().named("", "code-reviewer").is_none(), "{out}");

    // 일이 없는 Reviewer 는 어느 PM 이나 끝낸다.
    two.assign(OTHER_PM, OTHER_CLUSTER, "환율을 본다");
    let reviewer = two.join();
    two.finish(&reviewer, OTHER_REVIEW);
    assert!(lab.shell(PM_SESSION, "pm session end code-reviewer").ok().starts_with("끝냄: code-reviewer"));

    // 등록하지 않은 세션은 사용자의 터미널이 아니다.
    two.both();
    let before = (two.about_reviews(TASK).len(), two.about_reviews(OTHER).len());
    let refused = lab.shell(USER_SESSION, "pm session end code-reviewer --force").exits(1);
    assert!(refused.contains("task 를 적는다: `pm session end code-reviewer --task <task>`"), "{refused}");
    let refused = lab.pm(None, &["session", "end", "code-reviewer"]).exits(1);
    assert!(refused.contains(&format!("열린 일이 있다 ({CLUSTER}, {OTHER_CLUSTER})")), "{refused}");
    lab.pm(None, &["session", "end", "code-reviewer", "--force"]).ok();
    assert!(lab.records().named("", "code-reviewer").is_none());
    for (task, before, own, stranger) in [(TASK, before.0, CLUSTER, OTHER_CLUSTER), (OTHER, before.1, OTHER_CLUSTER, CLUSTER)] {
        let told = two.about_reviews(task);
        assert_eq!(told.len(), before + 1, "{told:?}");
        let last = told.last().unwrap();
        assert!(last.kind == MailKind::Drop && last.text.contains(own) && !last.text.contains(stranger), "{last:?}");
    }
}

/// PM 이 세션을 끄는 사이에 다른 PM 이 맡긴 리뷰는 지워지지 않는다.
#[test]
fn a_review_assigned_while_ending_is_kept() {
    let (two, _) = Two::reviewing("reviewer-end-race");
    let lab = &two.lab;
    let id = two.reviewer().id;
    lab.hold_harness("stop");
    let ending = lab.spawn_pm(PM_SESSION, &["session", "end", "code-reviewer", "--force"]);
    lab.until("끄기", || lab.harness_calls("began", "stop") > 0);
    two.assign(OTHER_PM, OTHER_CLUSTER, "환율을 본다");
    lab.release_harness("stop");
    let ended = ending.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&ended.stderr).into_owned();
    assert!(ended.status.code() == Some(1) && said.contains(&format!("다른 task 의 리뷰가 더해져 등록을 지우지 않았다: {OTHER_CLUSTER} ({OTHER})")), "{said}");
    assert_eq!((two.reviewer().id, two.targets()), (id, vec![CLUSTER.to_string(), OTHER_CLUSTER.to_string()]));
}

/// 전체 시험을 기다리는 리뷰도 그 task 의 것이다. 다른 PM 은 거두지 못하고, 터미널이 거두면 맡긴 PM 이 안다. 기다리는 동안 task 는 끝나지 않는다.
#[test]
fn a_review_waiting_for_the_tests_belongs_to_its_task() {
    let (two, reviewer) = Two::with_both("claude", "reviewer-waiting");
    let lab = &two.lab;
    two.finish(&reviewer, REVIEW);
    two.finish(&reviewer, OTHER_REVIEW);
    // 다른 명령으로 바꾼 저장소라 시험의 기록이 없다.
    lab.pm(None, &["config", "verify", "shop", "command: git --exec-path"]).ok();
    let out = two.assign(PM_SESSION, CLUSTER, "다시 본다");
    assert!(out.contains("전체 시험을 먼저 돌린다"), "{out}");
    let waiting = || lab.records().leases.iter().filter(|lease| !lease.waiting.is_empty()).count();
    let refused = lab.shell(OTHER_PM, "pm session end code-reviewer --force").exits(1);
    assert!(refused.contains(&format!("다른 task 의 리뷰가 있다: {CLUSTER} ({TASK})")) && waiting() == 1, "{refused}");
    lab.shell(PM_SESSION, "pm session end developer").ok();
    let refused = two.task_not_ended();
    assert!(refused.contains(&format!("맡긴 리뷰가 끝나지 않았음: {CLUSTER} (code-reviewer)")) && waiting() == 1, "{refused}");
    let before = two.about_reviews(TASK).len();
    let out = lab.pm(None, &["session", "end", "code-reviewer", "--force"]).ok();
    assert!(out.contains(&format!("거둠: {CLUSTER} 의 리뷰를 맡기지 않는다")) && waiting() == 0, "{out}");
    let told = two.about_reviews(TASK);
    assert!(told.len() == before + 1 && told.last().unwrap().text.contains(&format!("{CLUSTER} 의 리뷰를 거뒀다")), "{told:?}");
}

/// 사용자가 띄운 세션도 전담 Reviewer 가 된다. 살아 있는 동안 다른 세션은 되지 못하고, 닫힌 뒤에는 맡은 일까지 이어받는다.
#[test]
fn a_user_session_becomes_the_reviewer() {
    let two = Two::new("reviewer-user");
    let lab = &two.lab;
    write(&lab.home.join(".project_manager/wiki/roles/code-reviewer.local.md"), "돈 계산은 두 번 본다\n");
    let joined = lab.shell(USER_SESSION, "pm session join code-reviewer").ok();
    assert!(joined.contains("이 프로젝트의 세션, claude).\n") && joined.contains("맡은 일 없음") && joined.contains("돈 계산은 두 번 본다"), "{joined}");
    lab.set_status(USER_SESSION, Some("busy"));
    let id = two.reviewer().id;
    let launches = lab.launches().len();
    let out = two.assign(PM_SESSION, CLUSTER, "쿠폰을 본다");
    assert!(out.contains("세션 이어 씀") && lab.launches().len() == launches, "{out}");
    let second = "cccccccc-0000-4000-8000-000000000002";
    let refused = lab.shell(second, &format!("pm session join code-reviewer --task {OTHER}")).exits(1);
    assert!(refused.contains("같은 이름의 세션이 살아 있다. 끝내려면 `pm session end code-reviewer`"), "{refused}");
    lab.set_status(USER_SESSION, None);
    let joined = lab.shell(second, &format!("pm session join code-reviewer --task {OTHER}")).ok();
    assert!(joined.contains("쿠폰을 본다"), "{joined}");
    assert_eq!((two.reviewer().id, two.reviewer().session.as_str(), two.targets()), (id, second, vec![CLUSTER.to_string()]));

    // 다른 역할은 task 없이 등록하지 않는다.
    let third = "cccccccc-0000-4000-8000-000000000003";
    let usage = lab.shell(third, "pm session join qa").exits(2);
    assert!(usage.contains("사용법: `pm session join qa --task <task>`. task 없이 등록하는 이름은 code-reviewer 다"), "{usage}");
    assert!(lab.records().by_session(third).is_none() && !lab.home.join(".project_manager/.local/session-claims/@qa.json").exists());
    let joined = lab.shell(third, &format!("pm session join qa --task {OTHER}")).ok();
    assert!(joined.starts_with(&format!("qa 로 등록했다 (등록 번호 {}, task {OTHER}, claude).\n", lab.records().by_session(third).unwrap().id)), "{joined}");
}

/// Reviewer 의 글은 지금 리뷰를 맡긴 PM 에게 간다. 맡은 리뷰가 없으면 이름에 task 를 적어야 한다. 이름을 바꾼 task 에도 답이 닿는다.
#[test]
fn letters_name_the_task() {
    let (two, reviewer) = Two::with_both("claude", "reviewer-letters");
    let lab = &two.lab;
    lab.shell(&reviewer, "pm session send pm '쿠폰 칸이 비었다'");
    lab.shell(&reviewer, &format!("pm session send pm@{OTHER} '환율은 뒤에 본다'"));
    lab.shell(&reviewer, "pm session send developer '빈 칸은 왜 받나'").ok();
    lab.shell(&reviewer, &format!("pm session send developer@{OTHER} '환율 칸은 어디인가'")).ok();
    let texts = |task: &str| two.about_reviews(task).into_iter().map(|mail| mail.text).collect::<Vec<_>>();
    assert_eq!((texts(TASK), texts(OTHER)), (vec!["쿠폰 칸이 비었다".to_string()], vec!["환율은 뒤에 본다".to_string()]));
    // 티켓을 적으면 그 리뷰를 맡긴 PM 이 받는다. 맡지 않은 티켓이면 지금 리뷰의 PM 이다. 이름에 적은 task 가 먼저다.
    for (to, ticket, task, words) in [("pm", "T-0003", OTHER, "환율 칸이 비었다"), ("pm", "T-0001", TASK, "쿠폰 이름이 길다"), ("pm", "T-0002", TASK, "둘째 티켓도 본다"), ("pm@main", "T-0003", TASK, "환율과 겹친다")] {
        let count = |task: &str| two.about_reviews(task).len();
        let before = count(TASK) + count(OTHER);
        lab.shell(&reviewer, &format!("pm session send {to} '{words}' --ticket {ticket}"));
        let last = two.about_reviews(task).pop().unwrap();
        assert_eq!((last.text.as_str(), last.tickets.as_slice(), count(TASK) + count(OTHER)), (words, &[ticket.to_string()][..], before + 1));
    }
    let help = lab.pm(None, &["session", "send", "--help"]).ok();
    assert!(help.contains("PM 과 code-reviewer 만 보낸다") && !help.contains("PM 만 보낸다"), "{help}");
    for (task, own) in [(TASK, "빈 칸은 왜 받나"), (OTHER, "환율 칸은 어디인가")] {
        let developer = lab.records().named(task, "developer").unwrap().clone();
        let read = lab.shell(&developer.session, "pm session inbox").ok();
        assert!(read.contains("이 프로젝트의 code-reviewer 가 developer 에게. 사용자의 승인이 아니다.\n") && read.contains(own), "{read}");
    }
    let shown = lab.shell(PM_SESSION, "pm session inbox").ok();
    assert!(shown.contains("이 프로젝트의 code-reviewer 가 pm 에게.") && !shown.contains("의견이다"), "{shown}");
    // Developer 의 글에도 task 가 붙어 Reviewer 가 답할 수 있다. 다른 task 의 Developer 에게는 보내지 못한다.
    let developer = lab.records().named(OTHER, "developer").unwrap().session.clone();
    lab.shell(&developer, "pm session send code-reviewer '환율은 b 에 있다'").ok();
    let across = lab.shell(&developer, &format!("pm session send developer@{TASK} '묻는다'")).exits(1);
    assert!(across.contains("다른 task 의 PM 에게는 PM 이 보낸다"), "{across}");
    lab.shell(OTHER_PM, "pm session send code-reviewer '서두른다'").ok();

    // 편지에 적힌 task 도 이름을 따라간다.
    lab.shell(OTHER_PM, &format!("pm config task rename {OTHER} payment")).ok();
    let read = lab.shell(&reviewer, "pm session inbox").ok();
    assert!(read.contains("payment 의 developer 가 code-reviewer 에게. 사용자의 승인이 아니다. 답: `pm session send developer@payment '<글>'`"), "{read}");
    assert!(read.contains("payment 의 pm 이 code-reviewer 에게. 사용자의 승인이 아니다. 답: `pm session send pm@payment '<글>'`") && !read.contains("의견이다"), "{read}");
    lab.shell(&reviewer, "pm session send developer@payment '알았다'").ok();

    two.finish(&reviewer, REVIEW);
    two.finish(&reviewer, OTHER_REVIEW);
    let count = lab.mails().len();
    let refused = lab.shell(&reviewer, "pm session send pm '다 봤다'").exits(1);
    assert!(refused.contains("맡은 리뷰가 없어 어느 task 의 pm 인지 모른다") && refused.contains(&format!("pm@{TASK}")) && refused.contains("pm@payment"), "{refused}");
    assert_eq!(lab.mails().len(), count);
}

/// 슬롯을 돌려주어 맡긴 task 를 모르는 리뷰는 제출되지만 다른 PM 에게 알리지 않는다. 어느 PM 이나 거둘 수 있다.
#[test]
fn a_review_whose_slot_was_returned_tells_nobody() {
    let (two, reviewer) = Two::with_both("claude", "reviewer-returned");
    let lab = &two.lab;
    two.change(|records| {
        let lease = records.leases.iter_mut().find(|lease| lease.slot == SLOT).unwrap();
        (lease.state, lease.session) = ("idle".into(), String::new());
    });
    let out = two.finish(&reviewer, REVIEW);
    assert!(out.contains("제출: T-0001. 맡긴 task 에 PM 세션이 없어 알리지 않았다\n다음 리뷰\n"), "{out}");
    assert!(two.about_reviews(TASK).is_empty() && two.about_reviews(OTHER).is_empty());
    assert_eq!(lab.slots.git(&lab.slot(), &["branch", "--show-current"]).trim(), BRANCH);
}

/// 기다리는 리뷰를 먼저 내다 막히면, 출력이 알리라고 하는 이는 그 리뷰를 맡긴 PM 이다.
#[test]
fn a_blocked_submit_names_the_pm_of_that_review() {
    let (two, reviewer) = Two::with_both("claude", "reviewer-blocked");
    let lab = &two.lab;
    lab.write_review(&reviewer, OTHER_REVIEW, &[], &[]);
    let blocked = || lab.shell(&reviewer, &format!("pm session submit {OTHER_CLUSTER}")).exits(1);
    lab.slots.git(&two.other_slot(), &["checkout", "-q", "--detach"]);
    let told = blocked();
    assert!(told.contains(&format!("`pm session send pm@{OTHER} '{OTHER_SLOT} 를 task/rate 로 바꿔 달라")), "{told}");
    lab.slots.git(&two.other_slot(), &["checkout", "-q", "task/rate"]);
    let record = std::fs::read_to_string(two.cluster_file()).unwrap();
    write(&two.cluster_file(), &record.replace("branch: task/rate\n", ""));
    let told = blocked();
    assert!(told.contains(&format!("에 브랜치가 없다. PM 에게 알린다: `pm session send pm@{OTHER} '<글>'`")), "{told}");
    assert_eq!(two.targets(), [CLUSTER, OTHER_CLUSTER]);
}

/// 라운드를 올린 뒤 맡은 일을 지우기 전에 끊겼으면, 다시 낸 것이 맡긴 PM 에게만 가고 다음 리뷰가 이어진다. 다음 리뷰를 보이다가 끊겼으면 등록 명령이
/// 다시 보인다.
#[test]
fn an_interrupted_submit_reaches_its_own_pm() {
    let (two, reviewer) = Two::with_both("claude", "reviewer-cut");
    let lab = &two.lab;
    let open = two.reviewer().work;
    two.finish(&reviewer, REVIEW);
    let before = two.about_reviews(TASK).len();
    two.change(|records| records.named_mut("", "code-reviewer").unwrap().work = open);
    let again = lab.shell(&reviewer, "pm session submit").ok();
    assert!(again.contains(&format!("제출: T-0001 → pm@{TASK}")), "{again}");
    let (done, next) = again.split_once("다음 리뷰\n").unwrap_or_else(|| panic!("{again}"));
    assert!(!done.contains("T-0003") && next.contains("환율을 본다") && !again.contains(OTHER_SECRET), "{again}");
    assert_eq!((two.about_reviews(TASK).len(), two.about_reviews(OTHER).len(), two.targets()), (before + 1, 0, vec![OTHER_CLUSTER.to_string()]));
    let shown = lab.shell(&reviewer, "pm session join code-reviewer").ok();
    assert!(shown.contains("환율을 본다") && shown.contains(&format!("`pm session submit {OTHER_CLUSTER}`")) && !shown.contains(OTHER_SECRET), "{shown}");
}

/// 받아들인 지적을 고친 뒤의 둘째 리뷰도 같은 대화가 맡고, 그 사이의 다른 task 의 리뷰와 섞이지 않는다.
#[test]
fn a_second_review_of_a_cluster_stays_apart() {
    let (two, reviewer) = Two::reviewing("reviewer-second");
    let lab = &two.lab;
    lab.write_review(&reviewer, REVIEW, &["F-001"], &[]);
    lab.submit_review(&reviewer);
    two.assign(OTHER_PM, OTHER_CLUSTER, "환율을 본다");
    lab.shell(&reviewer, "pm session inbox").ok();
    let form = lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok();
    decide(lab, "T-0001", &form);
    let developer = lab.records().named(TASK, "developer").unwrap().session.clone();
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '고친다'").ok();
    lab.shell(&developer, "pm session inbox").ok();
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "고침\n").ok();
    let round = lab.round("T-0001/03-developer.md");
    lab.edit(&developer, &round, &crate::session_review::fixed(&std::fs::read_to_string(&round).unwrap())).ok();
    lab.shell(&developer, "pm session submit").ok();
    let out = two.assign(PM_SESSION, CLUSTER, "고친 것을 본다");
    assert!(out.contains(&format!("앞에 맡은 리뷰: {OTHER_CLUSTER} ({OTHER})")), "{out}");
    let out = two.finish(&reviewer, OTHER_REVIEW);
    let (_, next) = out.split_once("다음 리뷰\n").unwrap_or_else(|| panic!("{out}"));
    assert!(next.contains("고친 것을 본다") && next.contains("구현 라운드 2건은 판정을 낸 뒤에 보인다") && !next.contains("환율"), "{next}");
}
