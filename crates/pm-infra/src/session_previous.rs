//! 앞 대화에 묻기 — 같은 이름을 바로 앞에 가졌던 하네스의 대화를 물을 때만 이어 열고, 답하고 쉬면 끈다.
//!
//! 앞 대화는 이름의 행에 번호로만 남는다(`SessionRow::leave`). 물음을 보내면 `prev:<이름>` 행이 생기고 그 행이 물음과 답의 편지함이 된다. 이어 열고
//! 깨우는 길은 역할 세션의 것이고, 끝내는 일은 지켜보는 프로세스(`session_watch`)가 한다.

use crate::bootstrap_collect::read_optional_text;
use crate::clock::now_local;
use crate::ctx::Ctx;
use crate::log_store::next_task_session;
use crate::paths::log_file;
use crate::pool_store::{edit_records, Records};
use crate::session_next::reason_line;
use crate::session_store::{mail, mails_after, moved_text, post, read_seen, NewMail, Seen};
use crate::stores::ctx_pct;
use pm_core::exit::PmError;
use pm_core::home::Home;
use pm_core::session_rules::{copula, named_in, pm_of, previous_name, quoted_command, session_label, MailKind};
use pm_core::worktree_records::{OpenedBy, Previous, SessionRow};

/// 물음과 답 하나가 더 채우는 정도의 어림값(%p).
const QUESTION_PCT: i64 = 3;
/// 하네스가 대화를 압축하는 찬 정도.
const COMPACT_KEY: &str = "ctx.compact_at_pct";

/// 지금 앞 대화에 물을 수 있는가.
#[derive(Debug)]
pub enum Asking<'r> {
    /// 이 PC 에 앞 대화가 없다.
    Nothing,
    /// 물을 수 있다. 찬 정도와 마지막 움직임을 모르면 None 이다.
    Ready(&'r Previous, Option<Seen>),
    /// 보낸 물음에 답하는 중인 행.
    Open(&'r SessionRow),
    /// 물을 수 없는 까닭.
    Refused(String),
}

/// 이 세션이 지금 앞 대화에 물을 수 있는가. 안내, `send`, 인계의 끝줄이 모두 여기서 정한다. 사용자가 닫은 PM 의 대화를 뒤에서 다시 여는 것도 여기서만 받는다.
pub fn asking<'r>(ctx: &Ctx, records: &'r Records, row: &'r SessionRow) -> Result<Asking<'r>, PmError> {
    let Some(previous) = row.previous.as_ref().filter(|previous| previous.session != row.session) else { return Ok(Asking::Nothing) };
    let refused = |reason: String| Ok(Asking::Refused(reason));
    if let Some(open) = records.named(&row.task, &previous_name(&row.name)) {
        return if open.session == previous.session { Ok(Asking::Open(open)) } else { refused("더 앞의 대화가 아직 답하는 중이다. 답이 온 뒤에 다시 묻는다".into()) };
    }
    if let Some(other) = records.by_session(&previous.session) {
        if other.is_previous() {
            return refused("그 대화는 지금 다른 물음에 답하는 중이다. 잠시 뒤에 다시 묻는다".into());
        }
        let to = match other {
            other if other.task == row.task || other.project_wide() => Some(other.name.clone()),
            other if row.project_wide() => Some(named_in(&other.name, &other.task)),
            other if row.is_pm() && other.is_pm() => Some(pm_of(&other.task)),
            _ => None,
        };
        let send = to.map(|to| format!(". 그 세션에 보낸다: `pm session send {to} '<글>'`")).unwrap_or_default();
        return refused(format!("그 대화는 지금 {} {}{send}", session_label(&other.task, &other.name), copula(&other.name)));
    }
    if let Some(number) = previous.handoff {
        let log = read_optional_text(&log_file(&ctx.home))?.unwrap_or_default();
        let last = next_task_session(&ctx.home, &records.task_names(&row.task), &log)? - 1;
        if last > number {
            return refused(format!("마지막 인계({last}차)는 다른 PC 에서 했다. 기록으로 이어 간다"));
        }
    }
    let seen = read_seen(&ctx.home, &previous.session)?;
    let limit = ctx_pct(&ctx.home, COMPACT_KEY)? - QUESTION_PCT;
    match seen.as_ref().and_then(|seen| seen.pct).filter(|pct| *pct >= limit) {
        Some(pct) => refused(format!("{pct}% 차서 물으면 압축된다. 기록으로 이어 간다")),
        None => Ok(Asking::Ready(previous, seen)),
    }
}

/// 안내의 글. 물을 수 없으면 None 이고, 판정하지 못했으면 그 까닭이다.
pub fn offer_text(ctx: &Ctx, records: &Records, row: &SessionRow) -> Option<String> {
    let command = format!("`pm session send {} '<물음>'`", previous_name(&row.name));
    match asking(ctx, records, row) {
        Ok(Asking::Ready(previous, seen)) => {
            let full = seen.as_ref().and_then(|seen| seen.pct).map_or("찬 정도 모름".to_string(), |pct| format!("{pct}% 참"));
            let moved = seen.map(|seen| format!(", {}까지 씀", moved_text(seen.at))).unwrap_or_default();
            Some(format!("기록과 코드에 없는 것만 모아 한 번에 묻는다: {command}. 물음마다 앞 대화({}, {full}{moved})를 처음부터 다시 읽는다. 답은 메시지로 온다", previous.harness))
        }
        Ok(Asking::Open(open)) => Some(format!("메시지 {} 에 답하는 중이다. 더 물을 것은 지금 함께 보낸다: {command}", open.mail_to)),
        Ok(Asking::Nothing | Asking::Refused(_)) => None,
        Err(error) => Some(reason_line(error)),
    }
}

/// 물음을 적는다. 답할 행이 없으면 만든다. (답할 행, 메시지 번호, 이번에 만들었는가)다.
pub fn post_question(ctx: &Ctx, asker: &SessionRow, tickets: Vec<String>, text: &str) -> Result<(SessionRow, u64, bool), PmError> {
    let now = now_local(ctx.clock)?;
    edit_records(&ctx.home, |records| {
        let changed = || PmError::Reject("멈춤: 그 사이에 앞 대화가 바뀌었다. 같은 명령을 다시 부른다".into());
        let same = records.by_id(asker.id).is_some_and(|row| (&row.name, &row.session, &row.previous) == (&asker.name, &asker.session, &asker.previous));
        let previous = asker.previous.as_ref().filter(|_| same).ok_or_else(changed)?;
        let name = previous_name(&asker.name);
        let holder = records.by_session(&previous.session).map(|row| row.id);
        let (id, made) = match records.named(&asker.task, &name).map(|row| row.id) {
            open if open != holder => return Err(changed()),
            Some(open) => (open, false),
            None => {
                let row = SessionRow::new(&asker.task, &name, &previous.harness, OpenedBy::Pm, now);
                (records.add_session(SessionRow { session: previous.session.clone(), model: previous.model.clone(), reasoning: previous.reasoning.clone(), ..row }), true)
            }
        };
        let mail = post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Message, from: Some(asker), to: id, tickets, rounds: Vec::new(), text: text.to_string() })?;
        Ok((records.by_id(id).cloned().expect("방금 찾거나 만든 행"), mail.n, made))
    })
}

/// 앞 대화의 행 `row` 에 물은 세션. 마지막 물음의 보낸 쪽이라 이름이 바뀌어도 맞다. 그 사이에 끝났으면 None 이다.
pub fn asker_of<'r>(home: &Home, records: &'r Records, row: &SessionRow) -> Result<Option<&'r SessionRow>, PmError> {
    Ok(mail(home, row.mail_to)?.and_then(|mail| records.by_id(mail.from?)))
}

/// 온 물음을 모두 읽은 뒤에 물은 세션에 글을 보냈는가. 읽지 않은 물음이 있으면 `send` 가 답을 받지 않는다. 물은 세션이 없어졌으면 답할 곳이 없으므로 참이다.
pub fn settled(home: &Home, records: &Records, row: &SessionRow) -> Result<bool, PmError> {
    let Some(asker) = asker_of(home, records, row)? else { return Ok(true) };
    Ok(row.mail_to <= row.read_to && mails_after(home, asker.id, row.mail_to)?.iter().any(|mail| mail.from == Some(row.id)))
}

/// 답하지 못한 물음을 알리는 글.
pub fn unanswered(row: &SessionRow, reason: &str) -> String {
    format!("앞 대화가 메시지 {} 에 답하지 못했다. {}. 기록과 코드로 이어 간다", row.mail_to, reason.trim_end_matches('.'))
}

/// 물음이 끝났는데 끄지 못한 앞 대화를 알리는 글. `open` 은 그 대화를 여는 명령이다.
pub fn left_on(reason: &str, open: Option<&str>) -> String {
    let by_hand = open.map(|open| format!(". 사용자가 {} 로 열어 끝낸다", quoted_command(open))).unwrap_or_default();
    format!("앞 대화를 끄지 못해 켜진 채 남았다. {}{by_hand}", reason.trim_end_matches('.'))
}

/// 물은 세션에 알리는 편지.
pub fn asker_notice<'m>(asker: &SessionRow, text: String) -> NewMail<'m> {
    NewMail { kind: MailKind::Notice, from: None, to: asker.id, tickets: Vec::new(), rounds: Vec::new(), text }
}
