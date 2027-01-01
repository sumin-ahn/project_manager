//! `pm session list --json` 의 `progress` — 사용자가 할 것과 일마다의 단계, 지금 누구 차례인지.
//!
//! 일의 단계와 PM 의 다음 일은 `pm bootstrap` 의 할 일 목록과 같은 판정(`board_next`)이다. 여기서는 세션의 상태를 더하기만 한다.

use crate::session_list::{minutes_since, object, text, Shown, UserTurn, HOME_FILES};
use pm_core::session_rules::{asker_name, join_command, subject_particle, NoticeReason, SessionRole, NOTICE_ASKED, PM_NAME};
use pm_core::worktree_records::{OpenedBy, SessionRow, Work};
use pm_infra::ci_watch::watched_repos;
use pm_infra::cluster_store::CodeTrees;
use pm_infra::ctx::Ctx;
use pm_infra::pool_store::Records;
use pm_infra::session_board::open_work;
use pm_infra::session_harness::SessionState;
use pm_infra::session_next::{board_next, reason_line, unfinished_releases, WorkNext};
use pm_infra::session_steps::{steps, Halt, Step, StepState, StepView};
use pm_infra::session_store::moved_text;
use pm_pycompat::pyjson::JValue;

/// 지금 누구 차례인가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Turn {
    User,
    Working,
    Stuck,
    Pm,
}

/// 사용자가 할 것 하나.
pub(crate) struct Todo {
    pub session: u64,
    pub title: String,
    pub text: String,
    /// 그 세션을 여는 명령.
    pub command: Option<String>,
}

/// 일 하나의 줄.
pub(crate) struct WorkLine {
    pub task: String,
    pub id: String,
    pub title: String,
    pub tickets: Vec<(String, String, String)>,
    pub steps: Vec<StepView>,
    pub begun: bool,
    pub turn: Turn,
    pub now: String,
}

/// `notes` 는 할 것으로 세지 않고 알리는 글이다.
#[derive(Default)]
pub(crate) struct Progress {
    pub todo: Vec<Todo>,
    pub works: Vec<WorkLine>,
    pub notes: Vec<String>,
}

/// 이름과 주격 조사. PM 은 `PM` 이다.
fn subject_of(row: &SessionRow) -> String {
    if row.is_pm() { "PM 이".into() } else { format!("{} {}", row.name, subject_particle(&row.name)) }
}

fn titled(first: &str, count: usize) -> String {
    if count > 1 { format!("{first} 외 {}건", count - 1) } else { first.to_string() }
}

/// 보는 세션들과 그 일.
struct View<'v, 'r> {
    ctx: &'v Ctx<'v>,
    records: &'r Records,
    shown: &'v [Shown<'r>],
    /// task 가 둘 이상이면 PM 을 `PM (<task>)` 로 적는다.
    several: bool,
}

impl<'v> View<'v, '_> {
    fn shown(&self, id: u64) -> Option<&'v Shown<'v>> {
        self.shown.iter().find(|shown| shown.row.id == id)
    }

    fn user_turn(&self, row: &SessionRow) -> Option<UserTurn> {
        self.shown(row.id)?.attention.as_ref()?.user
    }

    fn minutes(&self, since: &str) -> String {
        minutes_since(since, self.ctx.clock.now()).map(|minutes| format!(" ({minutes}분)")).unwrap_or_default()
    }

    /// 사용자가 아니라 PM 이 정할, 그 일이 멈춘 까닭.
    fn stuck(&self, row: &SessionRow, work: &Work) -> Option<&'static str> {
        if self.user_turn(row).is_some() {
            return None;
        }
        let notice = work.notice.as_deref().filter(|notice| *notice != NOTICE_ASKED).and_then(NoticeReason::from_notice);
        let seen = || match self.shown(row.id)?.state {
            SessionState::Closed => Some(NoticeReason::Closed),
            SessionState::Failed(_) => Some(NoticeReason::Failed),
            _ => None,
        };
        // 다시 일하기 시작한 세션에도 앞의 표시가 잠시 남아 있다.
        let working = self.shown(row.id).is_some_and(|shown| shown.state == SessionState::Working);
        let notice = notice.filter(|notice| !working || *notice == NoticeReason::Stalled);
        notice.or_else(seen).map(NoticeReason::describe)
    }

    /// 이 task 에서 움직이는 것이 있는가. 사용자를 기다리는 세션과 물음에 답하는 앞 대화도 PM 이 기다려야 하는 것이다.
    fn moving(&self, task: &str) -> bool {
        self.records.sessions_of(task).any(SessionRow::is_previous) || open_work(self.records, task).any(|(row, work)| self.stuck(row, work).is_none()) || self.records.leases.iter().any(|lease| lease.session == task && !lease.waiting.is_empty())
    }

    /// 맡은 세션들로 정한 차례. 맡은 세션이 없으면 None 이다. `next` 는 PM 의 다음 일의 이름표다.
    fn assigned(&self, own: &[(&SessionRow, &Work)], next: Option<&str>, closed: &str) -> Option<(Turn, String)> {
        let asks = own.iter().find_map(|(row, _)| Some((row, self.user_turn(row)?)));
        if let Some((row, turn)) = asks {
            let what = match turn {
                UserTurn::Ask => "허용 정하기",
                UserTurn::Closed => "창 다시 열기",
                UserTurn::Unread => "창에 말 걸기",
                UserTurn::Failed => "창에서 이어 가기",
            };
            return Some((Turn::User, format!("내 차례: {what} ({})", row.name)));
        }
        if let Some((row, reason)) = own.iter().find_map(|(row, work)| Some((row, self.stuck(row, work)?))) {
            return Some((Turn::Stuck, format!("멈춤: {}. {reason}{closed}", row.name)));
        }
        let mut rows: Vec<u64> = own.iter().map(|(row, _)| row.id).collect();
        rows.sort_unstable();
        rows.dedup();
        // 조사보다 일을 하는 세션이 먼저다.
        let researcher = |work: &Work| work.role == SessionRole::Researcher.as_str();
        let (row, work) = own.iter().find(|(_, work)| !researcher(work)).or(own.first())?;
        let waits = own.iter().all(|(row, work)| row.now_and_waiting().1.iter().any(|waiting| waiting.message == work.message));
        let minutes = self.minutes(&work.since);
        let unknown = self.shown(row.id).is_none_or(|shown| matches!(shown.state, SessionState::Unknown(_)));
        let text = if waits {
            format!("{} 의 차례를 기다림{minutes}", row.name)
        } else {
            let who = if rows.len() > 1 { format!("{} 외 {}개가", row.name, rows.len() - 1) } else { subject_of(row) };
            let doing = if researcher(work) { "조사하는 중" } else if unknown { "맡음" } else { "하는 중" };
            format!("{who} {doing}{minutes}")
        };
        let more = next.map(|label| format!(", PM 차례: {label}")).unwrap_or_default();
        Some((Turn::Working, text + &more))
    }

    /// `rests` 는 PM 이 쉬는가, `closed` 는 PM 이 이어 가지 않는 까닭의 괄호다.
    fn work_line(&self, task: &str, work: WorkNext, own: &[(&SessionRow, &Work)], rests: bool, closed: &str) -> WorkLine {
        let label = work.label.as_deref();
        let mut by_pm = false;
        let (turn, now) = if let Some(found) = self.assigned(own, label, closed) {
            found
        } else if let Some(since) = &work.testing {
            (Turn::Working, format!("리뷰 앞의 전체 시험이 도는 중{}", self.minutes(since)))
        } else if let Some(halt) = work.halt {
            (Turn::Stuck, format!("멈춤: {}{closed}", halt.text()))
        } else if work.by_pm.is_some() && work.step == Some(Step::Build) {
            by_pm = !rests;
            if rests { (Turn::Pm, format!("PM 이 직접 고치던 중{closed}")) } else { (Turn::Working, "PM 이 직접 고치는 중".into()) }
        } else if let Some(label) = label {
            (Turn::Pm, format!("PM 차례: {label}{closed}"))
        } else {
            (Turn::Pm, format!("PM 이 정할 차례{closed}"))
        };
        let first = work.tickets.first().map_or("", |(id, title, _)| if title.is_empty() { id } else { title });
        WorkLine {
            task: task.to_string(),
            title: titled(first, work.tickets.len()),
            steps: steps(&work.members, work.testing.is_some(), turn == Turn::Stuck, by_pm),
            begun: work.begun || !own.is_empty(),
            id: work.id,
            tickets: work.tickets,
            turn,
            now,
        }
    }

    /// 일의 목록에 없는 열린 일. 세션마다 한 줄이고, 그 등록 번호와 함께다.
    fn other_lines(&self, task: &str, listed: &[(u64, u64, String)], closed: &str) -> Vec<(u64, WorkLine)> {
        let mut rows: Vec<(&SessionRow, Vec<(&SessionRow, &Work)>)> = Vec::new();
        for (row, work) in open_work(self.records, task).filter(|(row, work)| !listed.contains(&work_key(row, work))) {
            match rows.iter_mut().find(|(known, _)| known.id == row.id) {
                Some((_, works)) => works.push((row, work)),
                None => rows.push((row, vec![(row, work)])),
            }
        }
        let line = |(row, own): (&SessionRow, Vec<(&SessionRow, &Work)>)| {
            let first = own[0].1;
            let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
            let title = match &first.doc {
                Some(doc) => format!("문서 정리 ({})", titled(&name(doc), own.len())),
                None => titled(first.target(), own.len()),
            };
            let (turn, now) = self.assigned(&own, None, closed).expect("일이 있는 세션");
            (row.id, WorkLine { task: task.to_string(), id: format!("session-{}", row.id), title, tickets: Vec::new(), steps: Vec::new(), begun: true, turn, now })
        };
        rows.into_iter().map(line).collect()
    }

    /// 마지막 움직임의 괄호. 기록이 없으면 빈 글이다.
    fn moved(&self, shown: &Shown) -> String {
        shown.seen.as_ref().map(|seen| format!("(마지막 움직임 {})", moved_text(seen.at))).unwrap_or_default()
    }

    /// PM 이 쉬거나 닫혔을 때의 할 것과 알림. `begun` 은 시작한 일이 남아 있는가, `ci` 는 릴리즈의 CI 를 기다리는가다.
    fn pm_turn(&self, shown: &Shown, begun: bool, ci: bool) -> (Option<String>, Option<String>) {
        let (row, moved) = (shown.row, self.moved(shown));
        let moving = ci || self.moving(&row.task);
        match &shown.state {
            SessionState::Closed if row.session.is_empty() => ((shown.unread > 0).then(|| "PM 에게 온 메시지가 있다. PM 을 새로 연다".into()), None),
            SessionState::Closed => ((begun || shown.unread > 0).then(|| "PM 창이 닫혔다. 다시 열고 이어 가라고 한다".into()), None),
            SessionState::Idle if moving || shown.unread > 0 => (None, None),
            SessionState::Idle if begun => (Some(format!("PM 이 쉬고 있고 도는 일이 없다{moved}. PM 창에서 답하거나 이어 가라고 한다")), None),
            SessionState::Idle => (None, Some(format!("PM 이 쉬고 있다{moved}. PM 이 물은 것이 있으면 그 창에 있다"))),
            SessionState::Unknown(reason) if !moving => (None, Some(format!("PM 이 답을 기다리는지 알 수 없다{moved}. {reason}"))),
            _ => (None, None),
        }
    }

    /// 사용자가 할 것의 글.
    fn user_text(&self, row: &SessionRow, turn: UserTurn) -> String {
        let who = subject_of(row);
        match turn {
            UserTurn::Ask if row.opened_by == OpenedBy::Pm => format!("{who} 허용을 기다린다. 창을 열어 정한다"),
            UserTurn::Ask => format!("{who} 허용이나 답을 기다린다. 그 창에서 정한다"),
            UserTurn::Closed => format!("{} 창이 닫혔다. 다시 열고 {} 을 실행한다", row.name, join_command(&row.name, &row.task)),
            UserTurn::Unread => format!("{who} 읽지 않은 메시지가 있다. 그 창에 아무 말이나 하면 이어진다"),
            UserTurn::Failed => format!("{} 의 턴이 오류로 끝났다. 그 창에서 이어 간다", if row.is_pm() { "PM" } else { &row.name }),
        }
    }

    /// 할 것의 제목. 맡은 일의 제목이고, PM 이나 맡은 일이 없는 세션이면 그 이름이다.
    fn todo_title(&self, row: &SessionRow, titles: &[(u64, String)]) -> String {
        if row.is_pm() {
            return if self.several { format!("PM ({})", row.task) } else { "PM".into() };
        }
        let mut own: Vec<&str> = Vec::new();
        for (_, title) in titles.iter().filter(|(id, _)| *id == row.id) {
            if !own.contains(&title.as_str()) {
                own.push(title);
            }
        }
        own.first().map_or(row.name.clone(), |first| titled(first, own.len()))
    }
}

/// 열린 일 하나를 가리키는 값. 한 편지로 티켓 여럿을 맡긴다.
fn work_key(row: &SessionRow, work: &Work) -> (u64, u64, String) {
    (row.id, work.message, work.ticket.clone().or(work.doc.clone()).unwrap_or_default())
}

/// task 마다 `board_next` 와 `unfinished_releases` 를 한 번씩 부르고 세션의 상태를 더한다. 읽지 못한 task 는 `notes` 의 한 줄이다.
pub(crate) fn progress(ctx: &Ctx, records: &Records, shown: &[Shown], tasks: &[&str]) -> Progress {
    let trees = CodeTrees::new(&ctx.home, ctx.git);
    let view = View { ctx, records, shown, several: tasks.len() > 1 };
    let mut found = Progress::default();
    // 세션마다 맡은 일의 제목. task 마다의 시작한 일이 있는가.
    let (mut titles, mut begun): (Vec<(u64, String)>, Vec<&str>) = (Vec::new(), Vec::new());
    // 릴리즈의 CI 가 도는 task.
    let mut in_ci: Vec<&str> = Vec::new();
    let watched = watched_repos(&ctx.home).unwrap_or_else(|error| {
        found.notes.push(reason_line(error.into()));
        Vec::new()
    });
    for task in tasks.iter().copied() {
        let pm = records.named(task, PM_NAME).and_then(|row| view.shown(row.id));
        let rests = pm.is_none_or(|pm| matches!(pm.state, SessionState::Idle | SessionState::Closed | SessionState::Failed(_)));
        let closed = if pm.is_none_or(|pm| pm.state == SessionState::Closed) {
            " (PM 창이 닫혀 있음)"
        } else if rests && records.sessions_of(task).any(|row| asker_name(&row.name) == Some(PM_NAME)) {
            " (PM 이 앞 대화의 답을 기다림)"
        } else {
            ""
        };
        // 단계가 없는 줄.
        let plain = |id: String, title: String, turn: Turn, now: String| WorkLine { task: task.to_string(), id, title, tickets: Vec::new(), steps: Vec::new(), begun: true, turn, now };
        let (mut listed, mut slots, mut lines) = (Vec::new(), Vec::new(), Vec::new());
        let next = board_next(ctx, records, &trees, task).unwrap_or_else(|error| {
            found.notes.push(reason_line(error));
            lines.push(plain(format!("unread-{task}"), "일의 목록을 읽지 못함".into(), Turn::Stuck, format!("멈춤: {}{closed}", Halt::Record.text())));
            Default::default()
        });
        found.notes.extend(next.unread);
        for work in next.works {
            let holds = |own: &Work| own.cluster.as_deref() == Some(&work.id) || own.ticket.as_ref().is_some_and(|id| work.tickets.iter().any(|(known, _, _)| known == id));
            let own: Vec<(&SessionRow, &Work)> = open_work(records, task).filter(|(_, own)| holds(own)).collect();
            listed.extend(own.iter().map(|(row, work)| work_key(row, work)));
            slots.extend(work.by_pm.clone());
            let line = view.work_line(task, work, &own, rests, closed);
            titles.extend(own.iter().map(|(row, _)| (row.id, line.title.clone())));
            lines.push(line);
        }
        let of_pm = |id: String, title: String, doing: String, done: String| {
            let (turn, now) = if rests { (Turn::Pm, done + closed) } else { (Turn::Working, doing) };
            plain(id, title, turn, now)
        };
        let releases = unfinished_releases(ctx, records, &trees, task).unwrap_or_else(|error| {
            found.notes.push(reason_line(error));
            Vec::new()
        });
        let several = releases.iter().any(|(repo, _)| *repo != releases[0].0);
        for (repo, version) in releases {
            let of = if several { format!(" ({repo})") } else { String::new() };
            let (id, title) = (format!("release-{repo}-{version}"), format!("릴리즈 {version}{of}"));
            // 브랜치 없는 슬롯 둘이 같은 릴리즈를 들 수 있다.
            if lines.iter().any(|line| line.id == id) {
                continue;
            }
            // 릴리즈의 CI 는 끝나면 PM 을 깨운다.
            if rests && watched.contains(&repo) {
                in_ci.push(task);
                lines.push(plain(id, title, Turn::Working, format!("CI 가 끝나기를 기다림{closed}")));
            } else {
                lines.push(of_pm(id, title, "PM 이 하는 중".into(), "PM 이 하던 중".into()));
            }
        }
        let files = pm.map_or(0, |pm| pm.editing.iter().filter(|(slot, _)| slot == HOME_FILES || !slots.contains(slot)).count());
        if files > 0 {
            lines.push(of_pm(format!("pm-{task}"), "PM 이 티켓 없이 고치는 것".into(), format!("PM 이 고치는 중 (파일 {files}개)"), format!("PM 이 고치던 중 (파일 {files}개)")));
        }
        for (id, line) in view.other_lines(task, &listed, closed) {
            titles.push((id, line.title.clone()));
            lines.push(line);
        }
        if lines.iter().any(|line| line.begun) {
            begun.push(task);
        }
        found.works.extend(lines);
    }
    for shown in shown.iter() {
        let row = shown.row;
        let text = match shown.attention.as_ref().and_then(|attention| attention.user) {
            Some(turn) => Some(view.user_text(row, turn)),
            None if row.is_pm() => {
                let (text, note) = view.pm_turn(shown, begun.contains(&row.task.as_str()), in_ci.contains(&row.task.as_str()));
                found.notes.extend(note);
                text
            }
            None => None,
        };
        if let Some(text) = text {
            found.todo.push(Todo { session: row.id, title: view.todo_title(row, &titles), text, command: shown.open_command.clone() });
        }
    }
    let mut notes: Vec<String> = Vec::new();
    for note in std::mem::take(&mut found.notes) {
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    found.notes = notes;
    found.works.sort_by_key(|work| work.turn != Turn::User);
    found
}

pub(crate) fn progress_value(progress: &Progress) -> JValue {
    let string = |value: &str| text(Some(value));
    let list = |values: Vec<JValue>| JValue::Arr(values);
    let todo = |todo: &Todo| object(vec![("session", JValue::Int(todo.session.into())), ("title", string(&todo.title)), ("text", string(&todo.text)), ("command", text(todo.command.as_deref()))]);
    let step = |step: &StepView| {
        let state = match step.state {
            StepState::Done => "done",
            StepState::Now => "now",
            StepState::Later => "later",
            StepState::None => "none",
        };
        object(vec![("state", string(state)), ("text", string(&step.text))])
    };
    let ticket = |(id, title, now): &(String, String, String)| object(vec![("id", string(id)), ("title", string(title)), ("text", string(now))]);
    let work = |work: &WorkLine| {
        let turn = match work.turn {
            Turn::User => "user",
            Turn::Working => "working",
            Turn::Stuck => "stuck",
            Turn::Pm => "pm",
        };
        object(vec![
            ("task", string(&work.task)),
            ("id", string(&work.id)),
            ("title", string(&work.title)),
            ("tickets", list(work.tickets.iter().map(ticket).collect())),
            ("steps", list(work.steps.iter().map(step).collect())),
            ("begun", JValue::Bool(work.begun)),
            ("turn", string(turn)),
            ("now", string(&work.now)),
        ])
    };
    object(vec![
        ("todo", list(progress.todo.iter().map(todo).collect())),
        ("works", list(progress.works.iter().map(work).collect())),
        ("notes", list(progress.notes.iter().map(|note| string(note)).collect())),
    ])
}
