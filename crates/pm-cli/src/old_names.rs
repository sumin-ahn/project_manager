//! 옛 이름으로 부른 명령. 끊긴 이름 바꾸기를 잇고, 지난 번호, 지난 task 이름, 지난 세션 이름이 든 명령을 가린다.
//!
//! 읽는 명령은 지금 이름으로 고쳐 이어 간다. 그 밖의 명령은 돌리지 않고 고친 명령을 보인다. 지금 있는 이름은 지난 이름보다 먼저다.

use crate::cli::{self, BoardCommand, ClusterCommand, PmCommand};
use crate::config_cli::ConfigCommand;
use crate::domain::DomainCommand;
use crate::log::LogCommand;
use crate::session_cmd::{interrupt_guard, stop, SessionCommand};
use pm_core::board_command_rules::READ_SUBCOMMANDS;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::rename_rules::moved_session;
use pm_core::session_rules::{parse_session_name, project_wide_name, split_task};
use pm_core::shell_command::skip_root_options;
use pm_core::shell_render::shlex_quote;
use pm_core::ticket_rules::is_valid_ticket_id;
use pm_infra::ctx::Ctx;
use pm_infra::doc_page_store::module_docs;
use pm_infra::fs::{hold_now, HeldLock};
use pm_infra::paths::names_lock_file;
use pm_infra::pool_store::{read_records, Records};
use pm_infra::record_push::{renamed_first, resume_rename};
use pm_infra::rename::{share_names, Slots};
use pm_infra::session_store::caller;
use pm_infra::ticket_store::ticket_now;
use std::ffi::OsString;

const TASK_OPTION: &str = "--task";
const ACK_OPTION: &str = "--user-ack";
const CLUSTER_HEAD: &str = "C-";
/// 고친 명령에 그대로 보이는 낱말의 길이. 넘으면 글로 본다.
const SHOWN_WORD: usize = 80;

/// 돌 명령과, 끝날 때까지 쥐고 있을 이름 잠금.
pub(crate) type Entered = (PmCommand, Option<HeldLock>);

/// 끊긴 이름 바꾸기를 잇고, 지난 이름이 든 명령을 고쳐서 이어 가거나 거절한다. 안쪽 `Err` 는 종료 코드다.
pub(crate) fn enter(ctx: &Ctx, argv: &[OsString], command: PmCommand) -> Result<Result<Entered, Exit>, PmError> {
    let held = if writes_names(&command) {
        match hold_now(&names_lock_file(&ctx.home, None), true).map_err(EngineError::from)? {
            Some(held) => Some(held),
            None => return after_rename(ctx).map(Err),
        }
    } else {
        None
    };
    Ok(Ok((now_named(ctx, argv, command)?, held)))
}

/// 도는 이름 바꾸기가 끝나기를 기다린다. 그사이 이 명령의 번호가 다른 티켓의 것이 되었을 수 있어 돌지 않는다.
fn after_rename(ctx: &Ctx) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    match share_names(ctx, &Slots::from([None]), &|| guard.interrupted())? {
        None => Ok(Exit::Interrupted),
        Some(_) => Err(stop("이름을 바꾸는 명령이 돌았다. 지금 이름으로 다시 부른다".to_string())),
    }
}

/// board 나 task 를 고치는 명령. 이름 바꾸기와 함께 돌지 않는다. 이름을 바꾸는 명령과, 오래 도는 시험의 기록은 뺀다.
fn writes_names(command: &PmCommand) -> bool {
    match command {
        PmCommand::Board(BoardCommand::Reid(_) | BoardCommand::Prefix(_) | BoardCommand::Regression(_) | BoardCommand::LiveTest(_) | BoardCommand::Init(_)) => false,
        PmCommand::Board(_) | PmCommand::Undo(_) => !reads(command),
        PmCommand::Config(command) => matches!(
            command,
            ConfigCommand::TaskNew { .. }
                | ConfigCommand::TaskEnd { .. }
                | ConfigCommand::TaskClose { .. }
                | ConfigCommand::TaskReopen { .. }
                | ConfigCommand::TaskPrefix { .. }
                | ConfigCommand::TaskBranch { .. }
                | ConfigCommand::TodoAdd { .. }
                | ConfigCommand::TodoDone { .. }
        ),
        _ => false,
    }
}

fn now_named(ctx: &Ctx, argv: &[OsString], command: PmCommand) -> Result<PmCommand, PmError> {
    if runs_by_number(&command) {
        return Ok(command);
    }
    let reads = reads(&command);
    if let Some(said) = resume_rename(ctx, !reads)? {
        if !reads {
            return Err(renamed_first(&said));
        }
        ctx.out.err_line(&format!("앞의 이름 바꾸기를 이어서 끝냈다: {said}"));
    }
    if names_itself(&command) {
        return Ok(command);
    }
    // 낱말을 견주려면 글이어야 한다. 글이 아닌 인자에는 이름이 들지 않는다.
    let words: Vec<String> = argv.iter().map(|word| word.to_string_lossy().into_owned()).collect();
    let (fixed, moved) = fixed_words(ctx, &words)?;
    if moved.is_empty() {
        return Ok(command);
    }
    let said = moved.iter().map(|(old, now)| format!("{old} 는 {now} 로 바뀌었다")).collect::<Vec<_>>().join(", ");
    if !continues(&command) {
        return Err(stop(format!("{said}. 이 명령은 돌지 않았다\n다시 부른다: `{}`", shown(&fixed))));
    }
    ctx.out.err_line(&said);
    let again = cli::parse(fixed.into_iter().map(OsString::from));
    Ok(again.map_err(|error| EngineError::new("실행 오류", error.to_string()))?.command)
}

/// 등록 번호로 도는 것. 멈추면 안 된다.
fn runs_by_number(command: &PmCommand) -> bool {
    let watching = |command: &SessionCommand| {
        matches!(command, SessionCommand::Watch { .. } | SessionCommand::WatchTests { .. } | SessionCommand::WatchCi(_) | SessionCommand::Inbox { wait: true })
    };
    matches!(command, PmCommand::Hook(_)) || matches!(command, PmCommand::Session(command) if watching(command))
}

/// 저마다의 계획이 지난 이름을 보는 명령.
fn names_itself(command: &PmCommand) -> bool {
    match command {
        PmCommand::Board(BoardCommand::Reid(_) | BoardCommand::Prefix(_)) => true,
        PmCommand::Config(ConfigCommand::TaskNew { .. } | ConfigCommand::TaskRename { .. }) => true,
        PmCommand::Session(SessionCommand::Rename(_)) => true,
        _ => false,
    }
}

/// 아무것도 쓰지 않는 명령. 끊긴 이름 바꾸기를 네트워크 없이 잇고 제 일을 한다.
fn reads(command: &PmCommand) -> bool {
    match command {
        PmCommand::Board(command) => READ_SUBCOMMANDS.contains(&command.name()),
        PmCommand::Session(SessionCommand::Next | SessionCommand::List { .. }) => true,
        PmCommand::Undo(args) => args.commit.is_none(),
        PmCommand::Log(LogCommand::Tail | LogCommand::Material { .. }) => true,
        PmCommand::Domain(DomainCommand::List | DomainCommand::Affected(_) | DomainCommand::Lint) => true,
        PmCommand::Config(ConfigCommand::Status { .. } | ConfigCommand::Whoami | ConfigCommand::DelegateModels { .. }) => true,
        _ => false,
    }
}

/// 고친 이름으로 이어 가는 조회인가.
fn continues(command: &PmCommand) -> bool {
    matches!(
        command,
        PmCommand::Board(BoardCommand::List(_) | BoardCommand::Show(_) | BoardCommand::Cluster(ClusterCommand::Show { .. })) | PmCommand::Domain(DomainCommand::Affected(_))
    )
}

/// 다시 칠 명령. 긴 글은 줄인다. 앞의 `--home` 은 그대로 둔다.
fn shown(words: &[String]) -> String {
    let plain = words.len() - skip_root_options(&words[1..]).map_or(0, |(_, rest)| rest.len());
    let word = |(at, word): (usize, &String)| if at >= plain && (word.contains('\n') || word.chars().count() > SHOWN_WORD) { "'<같은 글>'".to_string() } else { shlex_quote(word) };
    std::iter::once("pm".to_string()).chain(words.iter().enumerate().skip(1).map(word)).collect::<Vec<_>>().join(" ")
}

/// 지난 이름을 지금 이름으로 바꾼 낱말들과, 바꾼 (지난 이름, 지금 이름).
fn fixed_words(ctx: &Ctx, words: &[String]) -> Result<(Vec<String>, Vec<(String, String)>), PmError> {
    let mut fixed = words.to_vec();
    let mut moved: Vec<(String, String)> = Vec::new();
    let Some((_, rest)) = skip_root_options(&words[1..]) else { return Ok((fixed, moved)) };
    let start = words.len() - rest.len();
    let end = rest.iter().position(|word| word == "--").map_or(words.len(), |at| start + at);
    let mut note = |old: &str, now: &str| {
        let pair = (old.to_string(), now.to_string());
        if !moved.contains(&pair) {
            moved.push(pair);
        }
    };
    for word in &mut fixed[start..] {
        let (head, value) = match word.split_once('=') {
            Some((head, value)) if head.starts_with("--") => (format!("{head}="), value),
            _ => (String::new(), word.as_str()),
        };
        let mut ids = Vec::new();
        for id in value.split(',') {
            // 목록 값의 `+T-0012`, `-T-0012` 도 그 번호다.
            let bare = id.trim().trim_start_matches(['+', '-']);
            match bare.strip_prefix(CLUSTER_HEAD).unwrap_or(bare) {
                number if is_valid_ticket_id(number) => match ticket_now(&ctx.home, ctx.out, number)? {
                    Some(now) => {
                        note(number, &now);
                        ids.push(id.replace(number, &now));
                    }
                    None => ids.push(id.to_string()),
                },
                _ => ids.push(id.to_string()),
            }
        }
        let new = head + &ids.join(",");
        *word = new;
    }
    let verbs: Vec<&str> = rest.iter().map(String::as_str).take_while(|word| !word.starts_with('-')).collect();
    let name_at = match verbs.as_slice() {
        ["config", "task", "todo", _, _, ..] => Some(4),
        ["config", "task", _, _, ..] => Some(3),
        ["session", "join" | "assign" | "send" | "end", _, ..] => Some(2),
        _ => None,
    };
    let tasks: Vec<(usize, String)> = (start..end).filter_map(|at| option_at(&words[..end], at, TASK_OPTION)).collect();
    if tasks.is_empty() && name_at.is_none() {
        return Ok((fixed, moved));
    }
    // 읽지 못하는 대여 기록은 그것을 쓰는 명령이 스스로 말한다.
    let Ok(records) = read_records(&ctx.home) else { return Ok((fixed, moved)) };
    let mut task = None;
    for (place, value) in tasks {
        let now = records.task_now(&value).to_string();
        if now != value {
            note(&value, &now);
            let acks = (start..end).filter_map(|at| option_at(&words[..end], at, ACK_OPTION)).filter(|(_, ack)| *ack == value);
            for place in acks.map(|(place, _)| place).chain([place]) {
                // `--task=<이름>` 은 `=` 뒤만 값이다.
                let head = fixed[place].len() - value.len();
                fixed[place].replace_range(head.., &now);
            }
        }
        task = Some(now);
    }
    if let Some(at) = name_at {
        let name = verbs[at];
        // `pm@<지난 task>`. 앞서 읽은 편지의 답 줄에 이 이름이 있다.
        let elsewhere = if verbs[1] == "send" { split_task(name).1 } else { None };
        let now = if let Some(task) = elsewhere {
            Some(format!("{}{}", &name[..name.len() - task.len()], records.task_now(task)))
        } else if verbs[0] == "config" {
            Some(records.task_now(name).to_string())
        } else {
            session_now(ctx, &records, task.as_deref(), name, verbs[1] == "assign")?
        };
        if let Some(now) = now.filter(|now| now != name) {
            note(name, &now);
            fixed[start + at].clone_from(&now);
        }
    }
    Ok((fixed, moved))
}

/// 이 자리의 낱말이 그 옵션(줄임 포함)이면 값이 든 낱말의 자리와 값.
fn option_at(words: &[String], at: usize, option: &str) -> Option<(usize, String)> {
    let word = &words[at];
    let (name, value) = word.split_once('=').map_or((word.as_str(), None), |(name, value)| (name, Some(value)));
    if name.len() <= 2 || !option.starts_with(name) {
        return None;
    }
    match value {
        Some(value) => Some((at, value.to_string())),
        None => Some((at + 1, words.get(at + 1)?.clone())),
    }
}

/// 지금 없는 세션 이름이 지난 이름이면 지금 이름. 세션 행을 먼저 보고, 없으면 모듈 문서를 본다. 맡기기는 다른 PC 가 바꾼 모듈의 이름을 이 PC 의
/// 행에 맞추는 명령이라(`assigns`), 행이 아직 옛 이름이어도 문서를 본다.
fn session_now(ctx: &Ctx, records: &Records, task: Option<&str>, name: &str, assigns: bool) -> Result<Option<String>, PmError> {
    let task = match task {
        _ if project_wide_name(name) => Some(String::new()),
        Some(task) => Some(task.to_string()),
        None => caller(&ctx.home, ctx.env)?.map(|row| row.task),
    };
    let module = parse_session_name(name).ok().and_then(|parsed| parsed.module);
    // 문서는 모듈이 있는 이름을 가릴 때만 읽는다. 깨진 문서가 있어도 다른 세션은 돈다.
    let now_a_module = |module: &String| -> Result<bool, PmError> { Ok(module_docs(&ctx.home)?.docs.iter().any(|doc| doc.name == *module)) };
    if let Some(task) = &task {
        if records.named(task, name).is_some() && (!assigns || module.as_ref().map_or(Ok(true), now_a_module)?) {
            return Ok(None);
        }
        if let Some(row) = records.sessions.iter().find(|row| row.task == *task && row.formerly.iter().any(|old| old == name)) {
            return Ok(Some(row.name.clone()));
        }
    }
    let Some(module) = module else { return Ok(None) };
    let docs = module_docs(&ctx.home)?.docs;
    if docs.iter().any(|doc| doc.name == module) {
        return Ok(None);
    }
    let doc = docs.iter().find(|doc| doc.formerly.contains(&module));
    Ok(doc.and_then(|doc| moved_session(name, &module, &doc.name)))
}
