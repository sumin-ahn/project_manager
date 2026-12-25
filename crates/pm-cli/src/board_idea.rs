//! idea 명령 — `idea list`·`idea new`·`idea promote`·`idea kill` (Python `cli/board_ticket.py` 의 idea 몫).
//!
//! idea 는 board 잠금을 쓰지 않는다(Python 과 같다, idea 는 다른 쓰기 명령과 같은 파일을 쓰지 않는다).

use crate::record::record;
use crate::board::read_home;
use crate::cli::IdeaCommand;
use crate::text_arg::read_text_arg;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::idea_rules::{idea_body, idea_list_line, transition_verb, IDEA_TITLE_WIDTH, NO_IDEAS_LINE};
use pm_core::ticket_rules::{slugify, tag_values, IDEA_STATUS_DIRS};
use pm_infra::record_push::{Edits, Place, Planned};
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::paths::{ideas_dir, rel_to_repo};
use pm_infra::ticket_store::{
    find_idea, load_ticket_soft, move_ticket_edit, next_idea_id, read_ticket, sorted_glob, write_ticket,
};
use pm_pycompat::pyfmt::py_str;
use pm_pycompat::pyyaml::Value;

/// idea 파일 이름의 glob(Python `[0-9]*.md`).
const IDEA_GLOB: &str = "[0-9]*.md";

pub(crate) fn cmd_idea(ctx: &Ctx, command: &IdeaCommand) -> Result<Exit, PmError> {
    match command {
        IdeaCommand::List { status, tag } => cmd_idea_list(ctx, status.as_deref(), tag.as_deref()),
        IdeaCommand::New { title, text, tag } => cmd_idea_new(ctx, title, text.as_deref(), tag.as_deref()),
        IdeaCommand::Promote { id } => transition_idea(ctx, id, "promoted"),
        IdeaCommand::Kill { id } => transition_idea(ctx, id, "killed"),
    }
}

fn type_error(text: String) -> PmError {
    EngineError::new("형식 오류", text).into()
}

/// `(fm.get("title") or "")[:60]` 를 `{:60s}` 로 쓸 수 있는 글. 글이 아닌 참 값은 Python 이 값 꼴마다 다른 `TypeError`·`KeyError`
/// 로 끝나는 자리다. Rust 는 어느 파일의 어느 칸 값 꼴이 틀렸는지 말하는 엔진 오류 하나로 끝낸다(종료 코드 1 은 같다, 다른 동작 15).
fn idea_title(home: &Home, path: &std::path::Path, fm: &Value) -> Result<String, PmError> {
    match fm.get("title") {
        None => Ok(String::new()),
        Some(value) if !value.truthy() => Ok(String::new()),
        Some(Value::Str(title)) => Ok(title.clone()),
        Some(other) => Err(type_error(format!(
            "idea 머리말 title 이 글이 아닙니다 — {} ({})",
            rel_to_repo(home, path),
            other.type_name()
        ))),
    }
}

/// `cmd_idea_list` — 읽기 명령(첫 줄 대상 저장소). 상태 폴더마다 이름 순, 태그로 거른다.
fn cmd_idea_list(ctx: &Ctx, status: Option<&str>, tag: Option<&str>) -> Result<Exit, PmError> {
    let home = read_home(&ctx.home, "idea list", ctx.out)?;
    let mut rows: Vec<(&str, std::path::PathBuf, Value)> = Vec::new();
    for dir_status in IDEA_STATUS_DIRS {
        if status.is_some_and(|wanted| !wanted.is_empty() && wanted != dir_status) {
            continue;
        }
        for path in sorted_glob(&ideas_dir(&home).join(dir_status), IDEA_GLOB)? {
            let Some((fm, _)) = load_ticket_soft(&home, &path, ctx.out) else { continue };
            if let Some(tag) = tag.filter(|tag| !tag.is_empty()) {
                if !tag_values(&fm).map_err(|e| type_error(e.0))?.iter().any(|value| value == tag) {
                    continue;
                }
            }
            rows.push((dir_status, path, fm));
        }
    }
    if rows.is_empty() {
        ctx.out.line(NO_IDEAS_LINE);
        return Ok(Exit::Success);
    }
    for (dir_status, path, fm) in rows {
        let tags = tag_values(&fm).map_err(|e| type_error(e.0))?.join(",");
        let iid = match fm.get("id") {
            Some(value) if value.truthy() => py_str(value),
            _ => String::new(),
        };
        let title: String = idea_title(&home, &path, &fm)?.chars().take(IDEA_TITLE_WIDTH).collect();
        ctx.out.line(&idea_list_line(dir_status, &iid, &title, &tags));
    }
    Ok(Exit::Success)
}

fn text(value: &str) -> Value {
    Value::Str(value.to_string())
}

/// `args.tag.split(",") if args.tag else []`.
fn split_list(raw: Option<&str>) -> Value {
    Value::Seq(raw.filter(|raw| !raw.is_empty()).map(|raw| raw.split(',').map(text).collect()).unwrap_or_default())
}

/// 새 idea 에 글이 없을 때의 거절.
const NO_IDEA_TEXT: &str = "멈춤: 글이 없다. 적을 것: 무엇을 하려는가, 왜 끌리는가, 정하지 못한 것";

/// `pm board idea new` — 다음 번호(네 자리)로 `open/` 에 글과 함께 만든다.
fn cmd_idea_new(ctx: &Ctx, title: &str, text: Option<&str>, tag: Option<&str>) -> Result<Exit, PmError> {
    let text = text.map(read_text_arg).transpose()?.unwrap_or_default().replace("\r\n", "\n");
    let body = text.trim_matches('\n');
    if body.trim().is_empty() {
        return Err(PmError::Reject(NO_IDEA_TEXT.into()));
    }
    record(ctx, Place::Home, &mut |ctx, edits| new_plan(ctx, edits, title, body, tag))
}

fn new_plan(ctx: &Ctx, edits: &mut Edits, title: &str, body: &str, tag: Option<&str>) -> Result<Planned<String>, PmError> {
    let home: &Home = &ctx.home;
    let iid = next_idea_id(home)?;
    let filename = format!("{iid}-{}.md", slugify(title));
    let today = today_local(ctx.clock)?;
    let fm = Value::Map(vec![
        (text("id"), text(&iid)),
        (text("title"), text(title)),
        (text("created"), text(&today)),
        (text("updated"), text(&today)),
        (text("type"), text("idea")),
        (text("status"), text("open")),
        (text("tags"), split_list(tag)),
    ]);
    let path = ideas_dir(home).join("open").join(filename);
    write_ticket(edits, &path, &fm, &format!("\n{}", idea_body(&iid, title, body)))?;
    let done = format!("created idea {iid} ({})", rel_to_repo(home, &path));
    Ok(Planned::Go { message: format!("idea new {iid}"), done })
}

/// 머리말 키 하나를 바꾸거나 끝에 더한다.
fn set_key(fm: &mut Value, key: &str, value: Value) {
    let Value::Map(entries) = fm else { unreachable!("매핑 확인을 지난 머리말") };
    match entries.iter_mut().find(|(name, _)| matches!(name, Value::Str(k) if k == key)) {
        Some((_, slot)) => *slot = value,
        None => entries.push((text(key), value)),
    }
}

/// `_transition_idea` — `open/` 에서만 옮기고 머리말 `status`·`updated` 를 맞춘다.
fn transition_idea(ctx: &Ctx, iid: &str, dst_status: &str) -> Result<Exit, PmError> {
    record(ctx, Place::Home, &mut |ctx, edits| transition_plan(ctx, edits, iid, dst_status))
}

fn transition_plan(ctx: &Ctx, edits: &mut Edits, iid: &str, dst_status: &str) -> Result<Planned<String>, PmError> {
    let verb = transition_verb(dst_status);
    let Some((status, path)) = find_idea(&ctx.home, iid)? else {
        ctx.out.err_line(&format!("idea not found: {iid}"));
        return Ok(Planned::Stop(Exit::UsageError));
    };
    if status != "open" {
        ctx.out.err_line(&format!("cannot {verb} idea {iid}: currently in {status}/"));
        return Ok(Planned::Stop(Exit::Rejected));
    }
    let (mut fm, body) = read_ticket(edits, &ctx.home, &path)?;
    set_key(&mut fm, "status", text(dst_status));
    set_key(&mut fm, "updated", text(&today_local(ctx.clock)?));
    let new_path = move_ticket_edit(edits, &path, dst_status, &fm, &body)?;
    let done = format!("{dst_status} idea {iid} ({})", rel_to_repo(&ctx.home, &new_path));
    Ok(Planned::Go { message: format!("idea {verb} {iid}"), done })
}
