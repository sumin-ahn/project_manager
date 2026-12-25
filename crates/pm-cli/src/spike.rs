//! `pm spike new|seal` — 설계 조사 문서를 만들고 확정한다(스킬 설계 3.7절).

use crate::cli::{value, PmCommand};
use crate::session_cmd::{confirmed, labeled, refuse_in_sandbox, shared_note, show_next, stop, stop_if_any};
use clap::{ArgMatches, Command};
use pm_core::adr_rules::validate_slug;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::spike_rules::{has_front, new_spike, sealed_text, spike_state, spike_title, SpikeState};
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::fs::{is_absent, read_text, FsError};
use pm_infra::home_docs::{clear_doc_mark, find_spike, home_rel, mark_new_doc, no_such_spike, spikes, spikes_dir, Spike};
use pm_infra::record_push::{changed_paths, push_record, Place, Planned};
use pm_infra::session_board::records_of;
use pm_infra::session_store::caller;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const SPIKE_COMMAND: &str = "spike";
const TEMPLATE_FILE: &str = "_template.md";

/// `pm spike …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpikeCommand {
    New { topic: String, title: String },
    Seal { name: String, user_ack: Option<String> },
}

pub fn spike_command() -> Command {
    let new = Command::new("new")
        .about("설계 조사 문서를 만든다. 같은 주제의 쓰던 조사가 있으면 그 경로를 보인다")
        .after_help("고르는 기준:\n  할지 말지 모르는 생각은 `pm board idea new` 로 적는다\n  코드를 읽거나 돌려 보아 정할 것이 있으면 조사를 쓴다")
        .arg(value("topic").value_name("주제").required(true).help("영어 소문자, 숫자, `-` 로 된 이름"))
        .arg(value("title").value_name("제목").required(true).help("제목 한 줄"));
    let seal = Command::new("seal")
        .about("조사를 확정하고 올린다. 확정한 조사는 고치지 않는다")
        .arg(value("name").value_name("이름").required(true).help("조사의 이름이나 경로"))
        .arg(value("user_ack").long("user-ack").value_name("이름").help("사용자가 확정을 확인했다. 값은 조사의 이름이다"));
    Command::new(SPIKE_COMMAND).about("설계 조사 문서.").subcommand_required(true).disable_help_subcommand(true).subcommand(new).subcommand(seal)
}

pub fn parse_spike(matches: &ArgMatches) -> PmCommand {
    let (name, m) = matches.subcommand().expect("spike 의 하위 명령은 필수");
    let text = |id: &str| m.get_one::<String>(id).cloned();
    PmCommand::Spike(match name {
        "new" => SpikeCommand::New { topic: text("topic").expect("필수 인자"), title: text("title").expect("필수 인자") },
        "seal" => SpikeCommand::Seal { name: text("name").expect("필수 인자"), user_ack: text("user_ack") },
        other => unreachable!("정의하지 않은 spike 하위 명령: {other}"),
    })
}

pub fn run_spike(ctx: &Ctx, command: &SpikeCommand) -> Result<Exit, PmError> {
    match command {
        SpikeCommand::New { topic, title } => cmd_new(ctx, topic, title),
        SpikeCommand::Seal { name, user_ack } => cmd_seal(ctx, name, user_ack.as_deref()),
    }
}

/// 조사 양식. 없으면 거절이다.
fn template(ctx: &Ctx) -> Result<String, PmError> {
    let path = spikes_dir(&ctx.home).join(TEMPLATE_FILE);
    match read_text(&path) {
        Ok(text) => Ok(text),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Err(stop(format!("조사 양식 {} 이 없다. 다시 받는다: `pm update`", home_rel(&ctx.home, &path)))),
        Err(error) => Err(EngineError::from(error).into()),
    }
}

/// `<주제>-<날짜>` 나 `<주제>-<날짜>-<수>` 인 이름인가.
fn is_of_topic(name: &str, topic: &str) -> bool {
    let Some(rest) = name.strip_prefix(topic).and_then(|rest| rest.strip_prefix('-')) else { return false };
    let mut parts = rest.split('-');
    let widths = [4, 2, 2];
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    widths.iter().all(|width| parts.next().is_some_and(|part| part.len() == *width && digits(part)))
        && parts.next().is_none_or(digits)
        && parts.next().is_none()
}

/// 있는 파일을 덮지 않고 쓴다. 있으면 거짓이다.
fn create(path: &Path, text: &str) -> Result<bool, PmError> {
    let failed = |error, path: &Path| EngineError::from(FsError::io(error, path));
    let folder = path.parent().expect("조사 폴더 안의 파일이다");
    std::fs::create_dir_all(folder).map_err(|error| failed(error, folder))?;
    match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => file.write_all(text.as_bytes()).map_err(|error| failed(error, path))?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(failed(error, path).into()),
    }
    Ok(true)
}

fn seal_line(name: &str) -> String {
    format!("사용자가 확인하면: `pm spike seal {name} --user-ack {name}`")
}

fn cmd_new(ctx: &Ctx, topic: &str, title: &str) -> Result<Exit, PmError> {
    if validate_slug(topic).is_err() {
        return Err(stop(format!("주제 {topic:?} 를 쓸 수 없다. 영어 소문자, 숫자, `-`, `_` 만 쓰고 소문자나 숫자로 시작한다. 예: coupon-expiry")));
    }
    if title.trim().is_empty() || title.contains(['\n', '\r']) {
        return Err(stop("제목은 빈 글이 아닌 한 줄이다"));
    }
    let row = caller(&ctx.home, ctx.env)?;
    let mut draft = None;
    for spike in spikes(&ctx.home)?.into_iter().filter(|spike| is_of_topic(&spike.name, topic)) {
        if spike.is_draft()? {
            draft = Some(spike);
            break;
        }
    }
    let name = match draft {
        Some(Spike { name, path }) => {
            ctx.out.line(&format!("쓰던 조사: {} (draft). 새로 만들지 않았다", home_rel(&ctx.home, &path)));
            name
        }
        None => {
            let date = today_local(ctx.clock)?;
            let session = row.as_ref().map_or_else(|| "터미널".to_string(), |row| format!("{}/{}", row.task, row.name));
            let text = new_spike(&template(ctx)?, title.trim(), &date, &session).map_err(stop)?;
            let (name, path) = create_first_free(ctx, &format!("{topic}-{date}"), &text)?;
            let shown = home_rel(&ctx.home, &path);
            if let Some(row) = &row {
                mark_new_doc(ctx, &records_of(ctx)?, row.id, &shown)?;
            }
            ctx.out.line(&format!("조사 문서: {shown} (draft)"));
            name
        }
    };
    ctx.out.line("나누기: `pm session submit '<제목>'`");
    ctx.out.line(&seal_line(&name));
    if row.is_some() {
        show_next(ctx, row.as_ref())?;
    }
    Ok(Exit::Success)
}

/// 같은 날의 확정본이 있으면 `-2` 부터 붙인 이름으로 만든다.
fn create_first_free(ctx: &Ctx, base: &str, text: &str) -> Result<(String, PathBuf), PmError> {
    let mut count = 1;
    loop {
        let name = if count == 1 { base.to_string() } else { format!("{base}-{count}") };
        let path = spikes_dir(&ctx.home).join(format!("{name}.md"));
        if create(&path, text)? {
            return Ok((name, path));
        }
        count += 1;
    }
}

fn next_after_seal(name: &str) -> [String; 2] {
    [
        format!("다음: `pm adr new --title '<제목>' --slug <영문 이름> --summary '<한 줄>' --related {name}`"),
        format!("      `pm board cluster new <묶음 이름> --tickets <T-NNNN,…> --spike raw/spikes/{name}.md --task <task>`"),
    ]
}

/// 확정한 뒤의 명령 둘. 등록한 세션이면 task 를 채운다.
fn say_next(ctx: &Ctx, name: &str) -> Result<(), PmError> {
    let row = caller(&ctx.home, ctx.env)?;
    for line in next_after_seal(name) {
        ctx.out.line(&row.as_ref().map_or(line.clone(), |row| line.replace("<task>", &row.task)));
    }
    if row.is_some() {
        show_next(ctx, row.as_ref())?;
    }
    Ok(())
}

/// 확정할 수 없는 까닭. 빈칸은 글에서 본다.
fn blank_problem(text: &str, template: &str, date: &str) -> Option<String> {
    if !has_front(text) {
        return Some("머리말(`---` 로 둘러싼 첫 줄들)이 없다. 양식의 머리말을 붙인다".to_string());
    }
    sealed_text(text, template, date).err().map(|blank| format!("빈칸이 남았다: {}. 뜻이 있는 글이면 백틱으로 감싼다", blank.join(", ")))
}

fn cmd_seal(ctx: &Ctx, given: &str, user_ack: Option<&str>) -> Result<Exit, PmError> {
    let Some((Spike { name, path }, text)) = find_spike(&ctx.home, given)? else {
        return Err(stop(no_such_spike(&ctx.home, given)?));
    };
    let shown = home_rel(&ctx.home, &path);
    if spike_state(&text) == SpikeState::Sealed {
        ctx.out.line(&format!("이미 확정한 조사다: {shown}"));
        say_next(ctx, &name)?;
        return Ok(Exit::Success);
    }
    let (template, date) = (template(ctx)?, today_local(ctx.clock)?);
    let mut problems = Vec::new();
    let me = caller(&ctx.home, ctx.env)?.map(|row| row.id);
    let records = records_of(ctx)?;
    let holder = records.home_editing.iter().find(|(marked, id)| *marked == shown && Some(*id) != me).map(|(_, id)| *id);
    if let Some(holder) = holder {
        if !changed_paths(ctx, Place::Home, Some(std::slice::from_ref(&path)))?.is_empty() {
            let who = records.by_id(holder).map_or_else(|| "다른 세션".to_string(), |row| format!("{} 의 {}", row.task, row.name));
            problems.push(format!("{shown} 은 {who} 가 고치는 중이다. 그 세션이 낸 뒤 다시 부른다"));
        }
    }
    if !confirmed(ctx, user_ack, &name)? {
        let title = spike_title(&text).unwrap_or_else(|| name.clone());
        problems.push(format!(
            "조사를 확정하려면 사용자의 확인이 있어야 한다. 사용자에게 물을 것: \"{title}\" 을 확정할까? 확정한 뒤에는 고치지 않는다. 그러라고 하면: `pm spike seal {name} --user-ack {name}`"
        ));
    }
    problems.extend(blank_problem(&text, &template, &date));
    stop_if_any(&problems)?;
    refuse_in_sandbox(ctx)?;
    let recorded = push_record(ctx, Place::Home, &mut |edits| {
        // 다른 PC 의 글을 받았을 수 있어 다시 본다.
        let bytes = edits.read(&path)?.ok_or_else(|| stop(format!("{shown} 이 없어졌다")))?;
        let text = String::from_utf8(bytes).map_err(|_| stop(format!("{shown} 이 UTF-8 이 아니다")))?;
        if let Some(problem) = blank_problem(&text, &template, &date) {
            return Err(stop(problem));
        }
        let (sealed, dropped) = sealed_text(&text, &template, &date).expect("방금 본 글이다");
        edits.write(&path, sealed.into_bytes())?;
        Ok(Planned::Go { message: format!("spike seal {name}"), done: dropped })
    })?
    .unwrap_or_else(|_| unreachable!("멈추지 않는 plan 이다"));
    clear_doc_mark(&ctx.home, &shown)?;
    ctx.out.line(&format!("확정: {shown}{}", shared_note("PM 홈에 올림", &recorded)));
    if !recorded.done.is_empty() {
        ctx.out.line(&labeled("지운 절", &recorded.done.join(", ")));
    }
    say_next(ctx, &name)?;
    Ok(Exit::Success)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_topic_matches_only_its_own_dates() {
        for name in ["coupon-2026-12-24", "coupon-2026-12-24-2"] {
            assert!(is_of_topic(name, "coupon"), "{name}");
        }
        for name in ["coupon-expiry-2026-12-24", "coupon", "coupon-2026-12", "coupon-2026-12-24-x", "coupon-2026-12-24-2-3", "web/coupon-2026-12-24"] {
            assert!(!is_of_topic(name, "coupon"), "{name}");
        }
    }
}
