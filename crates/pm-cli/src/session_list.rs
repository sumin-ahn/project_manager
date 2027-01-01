//! `pm session list` — 세션마다의 상태, 맡은 일, 고치는 중인 파일을 표나 JSON 으로 보인다.
//!
//! 상태는 하네스마다 한 번 물어 답한다. 관리자 앱이 JSON(`schema` 1)을 그대로 그린다.

use crate::assign_plan::launch_unit;
use crate::session_assign::{running_text, values_text};
use crate::session_cmd::open_command;
use crate::session_progress::{progress, progress_value, Progress};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::session_rules::{parse_session_name, quoted_command, NoticeReason, SessionRole, NOTICE_ASKED};
use pm_core::worktree_records::{Lease, OpenedBy, SessionRow, Waiting, Work};
use pm_infra::clock::{iso_seconds, parse_iso_seconds, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::delegate_config::{resolve_delegate, Resolved};
use pm_infra::pool_store::Records;
use pm_infra::record_push::{changed_paths, Place};
use pm_infra::session_board::records_of;
use pm_infra::session_harness::{harness_for, SessionError, SessionHarness, SessionState};
use pm_infra::session_store::{caller, mails_after, moved_text, read_seen, Seen};
use pm_infra::session_wake::{dead_end, waiter_present};
use pm_infra::stores::local_config;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use pm_pycompat::width::{display_width, pad_display};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA: i128 = 1;
pub(crate) const HOME_FILES: &str = "PM 홈";
const HEADERS: [&str; 6] = ["이름", "하네스와 모델", "상태", "대화", "맡은 일", "마지막 움직임"];

/// 한 세션을 보인 것.
pub(crate) struct Shown<'r> {
    pub row: &'r SessionRow,
    pub state: SessionState,
    pub seen: Option<Seen>,
    pub unread: usize,
    /// 지금 설정의 값. 사용자가 띄운 세션이면 None 이다.
    configured: Option<Resolved>,
    /// 슬롯과 그 안의 경로. PM 홈의 문서는 `HOME_FILES` 와 홈 기준 경로다.
    pub editing: Vec<(String, String)>,
    pub attention: Option<Attention>,
    pub open_command: Option<String>,
}

/// 확인이 필요한 까닭.
pub(crate) struct Attention {
    text: String,
    /// 사용자가 할 것이면 그 갈래. None 이면 PM 이 정한다.
    pub user: Option<UserTurn>,
}

/// 사용자가 세션에 할 것.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UserTurn {
    /// 허용이나 답을 정한다.
    Ask,
    /// 닫은 창을 다시 연다.
    Closed,
    /// 기다리지 않는 창에 말을 건다.
    Unread,
    /// 오류로 끝난 턴을 잇는다.
    Failed,
}

pub(crate) fn cmd_list(ctx: &Ctx, json: bool) -> Result<Exit, PmError> {
    let records = records_of(ctx)?;
    // 프로젝트의 세션이 부르면 터미널처럼 모든 task 의 것을 보인다.
    let task = caller(&ctx.home, ctx.env)?.map(|row| row.task).filter(|task| !task.is_empty());
    let rows: Vec<&SessionRow> = match &task {
        Some(task) => records.sessions_of(task).collect(),
        None => records.sessions.iter().collect(),
    };
    let shown = observe(ctx, &records, &rows)?;
    if json {
        let tasks: Vec<&str> = match &task {
            Some(task) => vec![task],
            None => records.tasks.iter().map(|task| task.name.as_str()).collect(),
        };
        ctx.out.machine_line(&dumps(&document(ctx, &records, &shown, &progress(ctx, &records, &shown, &tasks))?, JsonLayout::OneLine));
        return Ok(Exit::Success);
    }
    let waiting: Vec<(&Lease, &Waiting)> = records.leases.iter().filter(|lease| task.as_ref().is_none_or(|task| lease.session == *task)).flat_map(|lease| lease.waiting.iter().map(move |waiting| (lease, waiting))).collect();
    if rows.is_empty() {
        ctx.out.line("등록한 세션 없음");
    } else if task.is_some() {
        table(ctx, &records, &shown.iter().collect::<Vec<_>>())?.iter().for_each(|line| ctx.out.line(line));
    } else {
        let mut tasks: Vec<&str> = rows.iter().map(|row| row.task.as_str()).collect();
        // 프로젝트의 세션은 task 들 뒤다.
        tasks.sort_unstable_by_key(|name| (name.is_empty(), *name));
        tasks.dedup();
        for name in tasks {
            ctx.out.line(&if name.is_empty() { "프로젝트".to_string() } else { format!("task {name}") });
            let rows: Vec<&Shown> = shown.iter().filter(|shown| shown.row.task == name).collect();
            table(ctx, &records, &rows)?.iter().for_each(|line| ctx.out.line(line));
        }
    }
    for (lease, waiting) in &waiting {
        ctx.out.line(&format!("전체 시험을 기다리는 리뷰: {} → {} ({}, {} 부터)", waiting.cluster, waiting.name, lease.slot, waiting.since));
    }
    Ok(Exit::Success)
}

/// 하네스마다 값 하나를 만들어 모든 행을 묻는다. 묻지 못하면 모름과 까닭이다.
fn observe<'r>(ctx: &Ctx, records: &Records, rows: &[&'r SessionRow]) -> Result<Vec<Shown<'r>>, PmError> {
    let mut harnesses: BTreeMap<&str, Result<Box<dyn SessionHarness + '_>, SessionError>> = BTreeMap::new();
    let conf = local_config(&ctx.home).map_err(EngineError::from)?;
    let marked: Vec<PathBuf> = records.home_editing.iter().map(|(path, _)| ctx.home.root.join(path)).collect();
    // 변경이 남은 문서만 보인다. PM 이 고친 문서의 표시는 지우는 제출이 없다.
    let changed = if marked.is_empty() { Vec::new() } else { changed_paths(ctx, Place::Home, Some(&marked))? };
    let mut shown = Vec::new();
    for row in rows {
        let harness = harnesses.entry(&row.harness).or_insert_with(|| harness_for(ctx, &row.harness));
        let state = match harness {
            _ if row.session.is_empty() && row.opened_by == OpenedBy::User => SessionState::Closed,
            Ok(harness) => match harness.state(row) {
                Ok(state) => state,
                Err(SessionError::Engine(error)) => return Err(error.into()),
                Err(error) => SessionState::Unknown(error.to_string()),
            },
            Err(error) => SessionState::Unknown(error.to_string()),
        };
        let lost = match (&state, harness) {
            (SessionState::Closed | SessionState::Failed(_), Ok(harness)) if !row.is_pm() => dead_end(row, harness.can(row).delivery, state == SessionState::Closed),
            _ => None,
        };
        let unread = mails_after(&ctx.home, row.id, row.read_to)?.len();
        let waits = waiter_present(&ctx.home, row.id)?;
        let configured = parse_session_name(&row.name).ok().filter(|_| row.opened_by == OpenedBy::Pm).and_then(|name| {
            resolve_delegate(&conf, &launch_unit(&conf, &name), if name.hard { "hard" } else { "normal" }, None, None, None).ok()
        });
        let mut editing: Vec<(String, String)> =
            records.leases.iter().flat_map(|lease| lease.editing.iter().filter(|(_, id)| *id == row.id).map(|(path, _)| (lease.slot.clone(), path.clone()))).collect();
        let docs = records.home_editing.iter().filter(|(path, id)| *id == row.id && changed.contains(&ctx.home.root.join(path)));
        editing.extend(docs.map(|(path, _)| (HOME_FILES.to_string(), path.clone())));
        shown.push(Shown {
            attention: attention(row, &state, unread, waits, lost.as_deref()),
            // 사용자가 띄워 돌고 있는 세션을 한 번 더 열면 대화의 복사본이 생긴다. `pm` 이 띄운 세션의 대화가 없어졌으면 열 것이 없다.
            open_command: open_command(ctx, row, state == SessionState::Closed).filter(|_| lost.is_none() || row.opened_by == OpenedBy::User),
            seen: read_seen(&ctx.home, &row.session)?,
            row,
            state,
            unread,
            configured,
            editing,
        });
    }
    Ok(shown)
}

/// 확인이 필요한 까닭과 할 일. 없으면 None 이다. `lost` 는 메시지로 이어지지 않는 세션의 할 일이다.
fn attention(row: &SessionRow, state: &SessionState, unread: usize, waits: bool, lost: Option<&str>) -> Option<Attention> {
    // 답하지 않는 앞 대화는 지켜보는 프로세스가 끝내고 알린다.
    if row.is_previous() {
        return None;
    }
    let notice = row.work.iter().filter_map(|work| work.notice.as_deref()).find(|notice| *notice != NOTICE_ASKED).and_then(NoticeReason::from_notice);
    // 사용자가 띄운 창은 사용자만 이어 갈 수 있다. `pm` 이 띄운 세션은 PM 이 정한다.
    let by_user = row.opened_by == OpenedBy::User;
    let (text, user) = match state {
        SessionState::WaitingForUser(_) if by_user => ("허용이나 답을 기다린다. 그 창에서 정한다".into(), Some(UserTurn::Ask)),
        SessionState::WaitingForUser(_) => ("허용을 기다린다. 여는 명령으로 창을 열어 정한다".into(), Some(UserTurn::Ask)),
        SessionState::Closed if !row.work.is_empty() => (format!("닫혔는데 맡은 일이 있다. {}", lost.unwrap_or("메시지를 보내면 이어 연다")), by_user.then_some(UserTurn::Closed)),
        // 닫힌 PM 은 남은 일이 있는지도 보고 `progress` 가 정한다.
        SessionState::Closed if unread > 0 && row.is_pm() => (format!("닫혔는데 안 읽은 메시지가 {unread}건 있다. 다음 `pm bootstrap --task {}` 가 보인다", row.task), None),
        SessionState::Closed if unread > 0 => (format!("닫혔는데 안 읽은 메시지가 {unread}건 있다{}", lost.map(|then| format!(". {then}")).unwrap_or_default()), by_user.then_some(UserTurn::Closed)),
        SessionState::Idle if unread > 0 && !waits && by_user => {
            (format!("안 읽은 메시지가 {unread}건 있는데 기다리지 않아 깨울 수 없다. 그 창에 아무 말이나 하면 이어진다"), Some(UserTurn::Unread))
        }
        SessionState::Failed(reason) => (format!("턴이 오류로 끝났다: {reason}{}", lost.map(|then| format!(". {then}")).unwrap_or_default()), by_user.then_some(UserTurn::Failed)),
        _ => (format!("{}. PM 이 이어 갈지 정한다", notice?.describe()), None),
    };
    Some(Attention { text, user })
}

fn state_name(state: &SessionState) -> &'static str {
    match state {
        SessionState::Working => "working",
        SessionState::Idle | SessionState::Failed(_) => "idle",
        SessionState::WaitingForUser(_) => "waiting",
        SessionState::Closed => "closed",
        SessionState::Unknown(_) => "unknown",
    }
}

fn state_text(state: &SessionState) -> &'static str {
    match state {
        SessionState::Working => "일하는 중",
        SessionState::Idle | SessionState::Failed(_) => "쉼",
        SessionState::WaitingForUser(_) => "허용 대기",
        SessionState::Closed => "닫힘",
        SessionState::Unknown(_) => "모름",
    }
}

fn configured_text(configured: &Resolved) -> String {
    values_text(&configured.harness, Some(&configured.model), configured.reasoning.as_deref())
}

/// 띄울 때의 값이 지금 설정과 다르면 설정의 값.
fn differs(shown: &Shown) -> Option<String> {
    let row = shown.row;
    let configured = shown.configured.as_ref().map(configured_text)?;
    (configured != values_text(&row.harness, row.model.as_deref(), row.reasoning.as_deref())).then_some(configured)
}

/// 그때부터 지난 분.
pub(crate) fn minutes_since(since: &str, now: UtcInstant) -> Option<i64> {
    parse_iso_seconds(since).map(|since| (now.secs - since.secs).max(0) / 60)
}

/// 맡은 일 하나와 지난 시간(`T-0012 구현 (9분)`). 프로젝트의 세션이면 맡긴 task 와, 차례를 기다리는지도 적는다(`C-rate 리뷰 기다림 (2분, billing)`).
fn work_text(records: &Records, row: &SessionRow, work: &Work, now: UtcInstant) -> String {
    let minutes = minutes_since(&work.since, now).map(|minutes| format!("{minutes}분"));
    let task = records.work_task(row, work).filter(|_| row.project_wide()).map(str::to_string);
    let waits = if row.now_and_waiting().1.iter().any(|waiting| waiting.message == work.message) { " 기다림" } else { "" };
    let notes: Vec<String> = minutes.into_iter().chain(task).collect();
    let notes = if notes.is_empty() { String::new() } else { format!(" ({})", notes.join(", ")) };
    format!("{} {}{waits}{notes}", work.target(), SessionRole::work_label(&work.role))
}

/// 보일 일들. 프로젝트의 세션이면 티켓이 여럿인 리뷰도 하나다.
fn shown_works(row: &SessionRow) -> Vec<&Work> {
    let mut works: Vec<&Work> = Vec::new();
    for work in &row.work {
        if !row.project_wide() || !works.iter().any(|known| (known.message, known.target()) == (work.message, work.target())) {
            works.push(work);
        }
    }
    works
}

// ── 표 ───────────────────────────────────────────────────────────────────

fn table(ctx: &Ctx, records: &Records, rows: &[&Shown]) -> Result<Vec<String>, PmError> {
    let now = ctx.clock.now();
    let mut cells = vec![HEADERS.map(str::to_string)];
    for shown in rows {
        let row = shown.row;
        let works: Vec<String> = shown_works(row).into_iter().map(|work| work_text(records, row, work, now)).collect();
        cells.push([
            row.name.clone(),
            running_text(ctx, row)?,
            state_text(&shown.state).to_string(),
            shown.seen.as_ref().and_then(|seen| seen.pct).map_or("모름".into(), |pct| format!("{pct}%")),
            if row.is_previous() { "물음에 답하는 앞 대화".into() } else if works.is_empty() { "없음".into() } else { works.join(", ") },
            shown.seen.as_ref().map_or("모름".into(), |seen| moved_text(seen.at)),
        ]);
    }
    let widths: Vec<usize> = (0..HEADERS.len()).map(|column| cells.iter().map(|row| display_width(&row[column])).max().unwrap_or(0)).collect();
    let mut lines: Vec<String> =
        cells.iter().map(|row| row.iter().zip(&widths).map(|(cell, width)| pad_display(cell, *width)).collect::<Vec<_>>().join("  ").trim_end().to_string()).collect();
    lines.extend(editing_lines(rows));
    for shown in rows {
        if let SessionState::Unknown(reason) = &shown.state {
            lines.push(format!("상태를 모르는 세션: {}. {reason}", shown.row.name));
        }
        if let Some(attention) = &shown.attention {
            let open = shown.open_command.as_ref().map(|command| format!(". 여는 명령 {}", quoted_command(command))).unwrap_or_default();
            lines.push(format!("확인할 세션: {}. {}{open}", shown.row.name, attention.text));
        }
        if let Some(configured) = differs(shown) {
            lines.push(format!("설정과 다른 값으로 도는 세션: {} (설정은 {configured}). 새로 띄울 때부터 쓴다.", shown.row.name));
        }
    }
    Ok(lines)
}

fn editing_lines(rows: &[&Shown]) -> Vec<String> {
    let mut slots: Vec<&str> = rows.iter().flat_map(|shown| shown.editing.iter().map(|(slot, _)| slot.as_str())).collect();
    slots.sort_unstable();
    slots.dedup();
    let width = rows.iter().filter(|shown| !shown.editing.is_empty()).map(|shown| display_width(&shown.row.name)).max().unwrap_or(0);
    let mut lines = Vec::new();
    for slot in slots {
        lines.push(format!("고치는 중인 파일 ({slot})"));
        for shown in rows {
            let files: Vec<&str> = shown.editing.iter().filter(|(own, _)| own == slot).map(|(_, path)| path.as_str()).collect();
            if !files.is_empty() {
                lines.push(format!("  {}  {}", pad_display(&shown.row.name, width), files.join(", ")));
            }
        }
    }
    lines
}

// ── JSON ─────────────────────────────────────────────────────────────────

pub(crate) fn text(value: Option<&str>) -> JValue {
    value.map_or(JValue::Null, |value| JValue::Str(value.to_string()))
}

pub(crate) fn object(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn values(harness: &str, model: Option<&str>, reasoning: Option<&str>) -> JValue {
    object(vec![("harness", text(Some(harness))), ("model", text(model)), ("reasoning", text(reasoning))])
}

fn local_iso(ctx: &Ctx, at: SystemTime) -> Result<Option<String>, EngineError> {
    let Ok(since) = at.duration_since(UNIX_EPOCH) else { return Ok(None) };
    let at = UtcInstant { secs: i64::try_from(since.as_secs()).unwrap_or(i64::MAX), micros: 0 };
    Ok(Some(iso_seconds(at, ctx.clock.local_offset(at)?)))
}

fn document(ctx: &Ctx, records: &Records, shown: &[Shown], progress: &Progress) -> Result<JValue, PmError> {
    let sessions = shown.iter().map(|shown| session(ctx, records, shown)).collect::<Result<Vec<_>, _>>()?;
    Ok(object(vec![("schema", JValue::Int(SCHEMA)), ("sessions", JValue::Arr(sessions)), ("progress", progress_value(progress))]))
}

fn session(ctx: &Ctx, records: &Records, shown: &Shown) -> Result<JValue, PmError> {
    let row = shown.row;
    let model = row.model.as_deref().or(shown.seen.as_ref().and_then(|seen| seen.model.as_deref()));
    let now = ctx.clock.now();
    let work = |work: &Work| object(vec![("target", text(Some(work.target()))), ("role", text(Some(&work.role))), ("since", text(Some(&work.since))), ("text", JValue::Str(work_text(records, row, work, now)))]);
    let state_reason = match &shown.state {
        SessionState::Unknown(reason) => Some(reason.as_str()),
        _ => None,
    };
    let last_move = match &shown.seen {
        Some(seen) => local_iso(ctx, seen.at)?,
        None => None,
    };
    Ok(object(vec![
        ("id", JValue::Int(row.id.into())),
        ("task", text(Some(&row.task))),
        ("name", text(Some(&row.name))),
        ("is_pm", JValue::Bool(row.is_pm())),
        ("opened_by", text(Some(row.opened_by.as_str()))),
        ("state", text(Some(state_name(&shown.state)))),
        ("state_text", text(Some(state_text(&shown.state)))),
        ("state_reason", text(state_reason)),
        ("running", values(&row.harness, model, row.reasoning.as_deref())),
        ("configured", shown.configured.as_ref().map_or(JValue::Null, |set| values(&set.harness, Some(&set.model), set.reasoning.as_deref()))),
        ("differs", JValue::Bool(differs(shown).is_some())),
        ("full_pct", shown.seen.as_ref().and_then(|seen| seen.pct).map_or(JValue::Null, |pct| JValue::Int(pct.into()))),
        ("unread", JValue::Int(shown.unread as i128)),
        ("last_move", text(last_move.as_deref())),
        ("moved", shown.seen.as_ref().map_or(JValue::Null, |seen| JValue::Str(moved_text(seen.at)))),
        ("work", JValue::Arr(shown_works(row).into_iter().map(work).collect())),
        ("editing", JValue::Arr(shown.editing.iter().map(|(slot, path)| JValue::Str(if slot == HOME_FILES { path.clone() } else { format!("{slot}/{path}") })).collect())),
        ("attention", text(shown.attention.as_ref().map(|attention| attention.text.as_str()))),
        ("open_command", text(shown.open_command.as_deref())),
    ]))
}
