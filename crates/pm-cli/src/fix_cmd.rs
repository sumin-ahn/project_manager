//! 만든 기록을 고치는 명령이 함께 쓰는 진입과, 티켓의 `edit`, `discard`, `reopen`, 그리고 `undo`.
//!
//! 계획 함수 하나를 미리보기와 실행이 함께 부른다. 못 하는 것이 하나라도 있으면 아무것도 바꾸지 않고, 할 수 있는 것만 적은 명령을 보인다.

use crate::rename_cmd;
use crate::session_cmd::{interrupt_guard, refuse_in_sandbox};
use crate::cli::{flag, text, value};
use clap::{Arg, ArgMatches, Command};
use pm_core::exit::{Exit, PmError};
use pm_core::fix_rules::{ListEdit, LINE_GONE, NOTHING};
use pm_core::shell_render::shlex_quote;
use pm_infra::ctx::Ctx;
use pm_infra::fs::HeldLock;
use pm_infra::record_push::{push_board_and_home_saying, push_record_saying, Edits, Place, Planned};
use pm_infra::record_undo::{find, numbers_back, plan_undo_fix, plan_undo_home, recent, short};
use pm_infra::rename::Request;
use pm_infra::ticket_fix::{drafts_note, plan_discard, plan_edit, plan_names, plan_reopen, Fix, TicketEdit};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::cell::RefCell;

/// 한 화면에 보이는 티켓의 수. JSON 에는 모두 든다.
const SHOWN_TICKETS: usize = 20;
/// 커밋 제목에 적는 번호의 수.
const SUBJECT_IDS: usize = 3;

/// 고치는 명령의 `--json`. `--dry-run` 없이도 받는다.
pub(crate) fn fix_json_flag() -> Arg {
    flag("json", "json").help("프로그램이 읽을 JSON 으로 낸다")
}

pub(crate) type Plan<'a> = &'a dyn Fn(&Ctx, &mut Edits) -> Result<Fix, PmError>;
type HomePlan<'a> = &'a dyn Fn(&Ctx, &Fix, &mut Edits) -> Result<Vec<String>, PmError>;

/// 고치는 명령 하나.
pub(crate) struct FixRequest<'a> {
    /// 커밋 제목의 앞부분(`edit`, `discard`, `adr edit`).
    pub verb: &'a str,
    /// 남은 번호로 다시 쓴 명령. 남은 번호가 없으면 부르지 않는다.
    pub command: &'a dyn Fn(&[String]) -> String,
    pub place: Place,
    pub plan: Plan<'a>,
    /// PM 홈의 몫. 있으면 board 와 함께 올린다. 함께 바뀌는 것의 줄을 준다.
    pub home: Option<HomePlan<'a>>,
}

/// 바뀌는 번호들(겹치지 않게, 나온 차례).
fn changed_ids(fix: &Fix) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for (id, _) in &fix.changes {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids
}

/// `edit T-0012 (제목, 태그)`. 계획이 적은 글이 있으면 그것이다.
fn subject(verb: &str, fix: &Fix) -> String {
    if !fix.subject.is_empty() {
        return format!("{verb} {}", fix.subject);
    }
    let ids = changed_ids(fix);
    let more = if ids.len() > SUBJECT_IDS { format!(" 외 {}장", ids.len() - SUBJECT_IDS) } else { String::new() };
    let mut fields: Vec<&str> = Vec::new();
    for field in fix.changes.iter().filter_map(|(_, line)| line.split_once(':').map(|(field, _)| field)) {
        if !fields.contains(&field) {
            fields.push(field);
        }
    }
    format!("{verb} {}{more} ({})", ids[..ids.len().min(SUBJECT_IDS)].join(", "), fields.join(", "))
}

/// 끝에 붙는 것이 다른 세 경우.
enum End<'a> {
    Preview,
    Refused,
    /// 되돌리는 명령의 커밋과, 원격까지 가지 못한 까닭.
    Done(Option<&'a str>, &'a str),
}

fn lines(request: &FixRequest, fix: &Fix, end: &End) -> Vec<String> {
    let ids = changed_ids(fix);
    let blocked = !fix.blocked.is_empty();
    if ids.is_empty() && fix.also.is_empty() && !blocked {
        return vec![if request.verb == UNDO_COMMAND { "이미 되돌아가 있다" } else { "바꿀 것이 없다" }.to_string()];
    }
    if blocked && request.verb == UNDO_COMMAND {
        return undo_refused(fix);
    }
    let mut lines = Vec::new();
    let mut part = |head: &str, rows: Vec<String>| {
        if !rows.is_empty() {
            lines.push(head.to_string());
            lines.extend(rows.into_iter().flat_map(|row| row.lines().map(|line| format!("  {line}")).collect::<Vec<_>>()));
        }
    };
    let shown = &ids[..ids.len().min(SHOWN_TICKETS)];
    let mut rows: Vec<String> = fix.changes.iter().filter(|(id, _)| shown.contains(id)).map(|(id, line)| format!("{id} {line}")).collect();
    rows.extend((ids.len() > shown.len()).then(|| format!("외 {}장", ids.len() - shown.len())));
    rows.extend(fix.also.iter().cloned());
    part(if matches!(end, End::Done(..)) { "바꾼 것" } else { "바꿀 것" }, rows);
    part("알릴 것", fix.notes.clone());
    part("못 하는 것", fix.blocked.iter().map(|(id, why)| format!("{id}: {why}")).collect());
    let command = command(request, fix);
    match end {
        _ if blocked => lines.extend((!command.is_empty()).then(|| format!("할 수 있는 것만: `{command}`"))),
        End::Preview => lines.push(format!("실행: `{command}`")),
        _ => {}
    }
    match end {
        End::Refused => lines.push("바뀐 것 없음".to_string()),
        End::Done(commit, note) => {
            lines.extend((!note.is_empty()).then(|| format!("이 PC 에만 적었다{note}")));
            lines.extend(commit.map(|commit| format!("되돌리기: `pm undo {commit}`")));
        }
        End::Preview => {}
    }
    lines
}

/// 할 수 있는 것만의 명령. 없으면 빈 글이다.
fn command(request: &FixRequest, fix: &Fix) -> String {
    let ids = changed_ids(fix);
    if ids.is_empty() { String::new() } else { (request.command)(&ids) }
}

fn pairs(rows: &[(String, String)]) -> JValue {
    JValue::Arr(rows.iter().map(|(one, two)| JValue::Arr(vec![JValue::Str(one.clone()), JValue::Str(two.clone())])).collect())
}

fn show(ctx: &Ctx, request: &FixRequest, fix: &Fix, end: &End, json: bool) {
    let lines = lines(request, fix, end);
    if !json {
        let refused = matches!(end, End::Refused);
        lines.iter().for_each(|line| if refused { ctx.out.err_line(line) } else { ctx.out.line(line) });
        return;
    }
    let text = |text: &str| JValue::Str(text.to_string());
    let last = match end {
        End::Preview => ("command", text(&command(request, fix))),
        End::Refused | End::Done(None, _) => ("undo", JValue::Null),
        End::Done(Some(commit), _) => ("undo", JValue::Arr(vec![text("undo"), text(commit)])),
    };
    let fields = [("changes", pairs(&fix.changes)), ("lines", JValue::Arr(lines.into_iter().map(JValue::Str).collect())), last, ("blocked", pairs(&fix.blocked))];
    ctx.out.machine_line(&dumps(&JValue::Obj(fields.into_iter().map(|(key, value)| (key.to_string(), value)).collect()), JsonLayout::OneLine));
}

fn preview(ctx: &Ctx, request: &FixRequest) -> Result<Fix, PmError> {
    let mut edits = Edits::in_place(ctx, request.place)?;
    let mut fix = (request.plan)(ctx, &mut edits)?;
    fix.notes.extend(drafts_note(ctx, request.place, &edits)?);
    if let Some(home) = request.home {
        let mut edits = Edits::in_place(ctx, Place::Home)?;
        fix.also.extend(home(ctx, &fix, &mut edits)?);
        fix.notes.extend(drafts_note(ctx, Place::Home, &edits)?);
    }
    Ok(fix)
}

/// 미리보기면 보이고, 아니면 바꾸고 원격까지 올린 뒤 되돌리는 명령을 보인다.
pub(crate) fn run(ctx: &Ctx, request: &FixRequest, dry_run: bool, json: bool) -> Result<Exit, PmError> {
    if dry_run {
        let fix = preview(ctx, request)?;
        show(ctx, request, &fix, &End::Preview, json);
        return Ok(if fix.blocked.is_empty() || json { Exit::Success } else { Exit::Rejected });
    }
    let guard = interrupt_guard()?;
    let (refused, home_part) = (RefCell::new(None), RefCell::new((Vec::new(), None)));
    let mut plan = |ctx: &Ctx, edits: &mut Edits| {
        edits.keep_drafts_apart();
        let mut fix = (request.plan)(ctx, edits)?;
        if !fix.blocked.is_empty() {
            *refused.borrow_mut() = Some(fix);
            return Ok(Planned::Stop(Exit::Rejected));
        }
        fix.notes.extend(drafts_note(ctx, request.place, edits)?);
        Ok(Planned::Go { message: subject(request.verb, &fix), done: fix })
    };
    let pushed = match request.home {
        None => push_record_saying(ctx, request.place, &mut plan),
        Some(home) => push_board_and_home_saying(ctx, &mut plan, &mut |ctx, fix, edits| {
            edits.keep_drafts_apart();
            let also = home(ctx, fix, edits)?;
            *home_part.borrow_mut() = (also, drafts_note(ctx, Place::Home, edits)?);
            Ok(())
        }),
    };
    let recorded = match pushed {
        Err(PmError::Reject(_)) if guard.interrupted() => return Ok(Exit::Interrupted),
        pushed => pushed?,
    };
    let recorded = match recorded {
        Ok(recorded) => recorded,
        Err(exit) => {
            if let Some(fix) = refused.take() {
                show(ctx, request, &fix, &End::Refused, json);
            }
            return Ok(exit);
        }
    };
    let mut fix = recorded.done;
    let (also, note) = home_part.take();
    fix.also.extend(also);
    fix.notes.extend(note.filter(|note| !fix.notes.contains(note)));
    let commit = recorded.commit.as_deref().map(short);
    show(ctx, request, &fix, &End::Done(commit, if commit.is_some() { &recorded.note } else { "" }), json);
    Ok(Exit::Success)
}

/// PM 홈의 문서만 고치는 명령. 쓸 수 없는 샌드박스 안이면 먼저 멈춘다.
pub(crate) fn run_at_home(ctx: &Ctx, verb: &str, command: &str, plan: Plan, dry_run: bool, json: bool) -> Result<Exit, PmError> {
    if !dry_run {
        refuse_in_sandbox(ctx)?;
    }
    run(ctx, &FixRequest { verb, command: &|_| command.to_string(), place: Place::Home, plan, home: None }, dry_run, json)
}

// ── 티켓 ────────────────────────────────────────────────────────────────────

pub struct EditArgs {
    pub ids: Vec<String>,
    pub edit: TicketEdit,
    pub dry_run: bool,
    pub json: bool,
}

pub(crate) fn list_text(edit: &ListEdit) -> String {
    match edit {
        ListEdit::Set(words) if words.is_empty() => NOTHING.to_string(),
        ListEdit::Set(words) => words.join(","),
        ListEdit::Change { add, drop } => add.iter().map(|word| format!("+{word}")).chain(drop.iter().map(|word| format!("-{word}"))).collect::<Vec<_>>().join(","),
    }
}

/// 명령에 적는 옵션 하나. `-` 로 시작하는 값은 `=` 로 이어야 다른 옵션으로 읽히지 않는다.
pub(crate) fn given(option: &str, value: &str) -> String {
    format!(" {option}{}{}", if value.starts_with('-') { '=' } else { ' ' }, shlex_quote(value))
}

fn edit_command(ids: &[String], edit: &TicketEdit) -> String {
    let values = [
        ("--title", edit.title.clone()),
        ("--move-to", edit.move_to.clone()),
        ("--depends", edit.depends.as_ref().map(list_text)),
        ("--touches", edit.touches.as_ref().map(list_text)),
        ("--tag", edit.tags.as_ref().map(list_text)),
        ("--tier", edit.tier.clone()),
        ("--design", edit.design.clone()),
        ("--estimate", edit.estimate.clone()),
        ("--cluster", edit.cluster.as_ref().map(|cluster| cluster.clone().unwrap_or_else(|| NOTHING.to_string()))),
    ];
    let options = values.into_iter().filter_map(|(option, value)| Some(given(option, &value?))).collect::<String>();
    format!("pm board edit {}{options}", ids.join(" "))
}

pub(crate) fn cmd_edit(ctx: &Ctx, args: &EditArgs) -> Result<Exit, PmError> {
    let request = FixRequest {
        verb: "edit",
        command: &|ids| edit_command(ids, &args.edit),
        place: Place::Board,
        plan: &|ctx, edits| plan_edit(ctx, &args.ids, &args.edit, edits),
        // 파일 이름은 제목을 바꿀 때만 바뀐다.
        home: args.edit.title.as_ref().map(|_| &(|ctx: &Ctx, fix: &Fix, edits: &mut Edits| plan_names(ctx, Place::Home, &fix.stems, edits)) as HomePlan),
    };
    run(ctx, &request, args.dry_run, args.json)
}

pub struct DiscardArgs {
    pub ids: Vec<String>,
    pub into: Vec<String>,
    pub reason: String,
    pub dry_run: bool,
    pub json: bool,
}

pub(crate) fn cmd_discard(ctx: &Ctx, args: &DiscardArgs) -> Result<Exit, PmError> {
    let into = if args.into.is_empty() { String::new() } else { format!(" --into {}", args.into.join(",")) };
    let request = FixRequest {
        verb: "discard",
        command: &|ids| format!("pm board discard {}{into}{}", ids.join(" "), given("--reason", &args.reason)),
        place: Place::Board,
        plan: &|ctx, edits| plan_discard(ctx, &args.ids, &args.into, &args.reason, edits),
        home: None,
    };
    run(ctx, &request, args.dry_run, args.json)
}

pub struct ReopenArgs {
    pub ids: Vec<String>,
    pub reason: String,
    pub dry_run: bool,
    pub json: bool,
}

pub(crate) fn cmd_reopen(ctx: &Ctx, args: &ReopenArgs) -> Result<Exit, PmError> {
    let request = FixRequest {
        verb: "reopen",
        command: &|ids| format!("pm board reopen {}{}", ids.join(" "), given("--reason", &args.reason)),
        place: Place::Board,
        plan: &|ctx, edits| plan_reopen(ctx, &args.ids, &args.reason, edits),
        home: None,
    };
    run(ctx, &request, args.dry_run, args.json)
}

// ── 되돌리기 ────────────────────────────────────────────────────────────────

pub(crate) const UNDO_COMMAND: &str = "undo";
/// 인자 없이 부르면 보이는 고침의 수.
const RECENT: usize = 10;

pub struct UndoArgs {
    pub commit: Option<String>,
    pub dry_run: bool,
    pub json: bool,
}

pub(crate) fn undo_command() -> Command {
    Command::new(UNDO_COMMAND)
        .about("고치는 명령(`pm board`, `pm adr`, `pm log` 의 `edit`, `discard` 와 `pm board reopen`, `pm board prefix`)이 한 것을 되돌린다. 커밋을 적지 않으면 되돌릴 수 있는 최근의 것을 보인다.")
        .arg(value("commit").value_name("커밋").help("되돌릴 커밋. 고친 명령의 끝 줄에 나온 것이다"))
        .arg(flag("dry_run", "dry-run").help("바꾸지 않고 무엇을 할지만 보인다"))
        .arg(fix_json_flag())
}

pub(crate) fn parse_undo(m: &ArgMatches) -> UndoArgs {
    UndoArgs { commit: text(m, "commit"), dry_run: m.get_flag("dry_run"), json: m.get_flag("json") }
}

/// 되돌릴 자리가 또 바뀐 것의 글. 바로 고치는 명령을 함께 보인다.
fn undo_refused(fix: &Fix) -> Vec<String> {
    let again = fix.blocked.iter().all(|(_, why)| why.contains(": 앞의 값 ") || why.starts_with(LINE_GONE));
    let mut lines = vec![if again { format!("멈춤: {} 뒤에 같은 자리가 또 바뀌었다.", fix.subject) } else { format!("멈춤: {} 을 되돌릴 수 없다.", fix.subject) }];
    lines.extend(fix.blocked.iter().map(|(id, why)| format!("  {id} {why}")));
    let options = [("제목", "--title '<제목>'"), ("task", "--move-to <task>"), ("먼저 끝낼 티켓", "--depends <티켓,…>"), ("고칠 파일", "--touches <경로,…>"), ("태그", "--tag <태그,…>"), ("난이도", "--tier <난이도>"), ("설계", "--design <required|n/a>"), ("크기", "--estimate <크기>"), ("묶음", "--cluster <묶음>")];
    let by_hand = fix.blocked.iter().filter_map(|(id, why)| {
        let (name, _) = why.split_once(": 앞의 값 ")?;
        let (_, option) = options.iter().find(|(known, _)| *known == name)?;
        Some(format!("`pm board edit {id} {option}`"))
    });
    let by_hand: Vec<String> = by_hand.collect();
    lines.push(if by_hand.is_empty() { "바뀐 것 없음".to_string() } else { format!("바뀐 것 없음. 고치려면: {}", by_hand.join(", ")) });
    lines
}

/// `names` 는 이 명령이 쥔 이름 잠금이다. 번호를 되돌리는 것은 이름 바꾸기라 그 잠금을 놓고 혼자 쥔다.
pub(crate) fn cmd_undo(ctx: &Ctx, args: &UndoArgs, names: Option<HeldLock>) -> Result<Exit, PmError> {
    let Some(commit) = &args.commit else { return show_recent(ctx, args.json) };
    let found = find(ctx, commit)?.map_err(|why| PmError::Reject(format!("멈춤: {why}\n바뀐 것 없음")))?;
    let command = format!("pm undo {}", short(found.commit()));
    if found.is_renumbering() {
        drop(names);
        return rename_cmd::run(ctx, &Request { command, decide: &|ctx| numbers_back(ctx, &found) }, args.dry_run, args.json);
    }
    let home = |ctx: &Ctx, _: &Fix, edits: &mut Edits| plan_undo_home(ctx, &found, edits);
    let request = FixRequest {
        verb: UNDO_COMMAND,
        command: &|_| command.clone(),
        place: if found.board.is_some() { Place::Board } else { Place::Home },
        plan: &|ctx, edits| plan_undo_fix(ctx, &found, edits),
        home: (found.board.is_some() && found.home.is_some()).then_some(&home),
    };
    run(ctx, &request, args.dry_run, args.json)
}

fn show_recent(ctx: &Ctx, json: bool) -> Result<Exit, PmError> {
    let found = recent(ctx, RECENT)?;
    if json {
        let row = |fix: &pm_infra::record_undo::FixCommit| {
            let fields = [("commit", short(fix.commit())), ("subject", &fix.subject), ("at", &fix.at)];
            JValue::Obj(fields.into_iter().map(|(key, value)| (key.to_string(), JValue::Str(value.to_string()))).collect())
        };
        ctx.out.machine_line(&dumps(&JValue::Arr(found.iter().map(row).collect()), JsonLayout::OneLine));
    } else if found.is_empty() {
        ctx.out.line("되돌릴 수 있는 고침이 없다");
    } else {
        ctx.out.line("되돌릴 수 있는 최근의 고침");
        found.iter().for_each(|fix| ctx.out.line(&format!("  {}  {}  {}", short(fix.commit()), fix.at, fix.subject)));
        ctx.out.line("되돌리기: `pm undo <커밋>`. 먼저 보려면 `--dry-run` 을 붙인다");
    }
    Ok(Exit::Success)
}
