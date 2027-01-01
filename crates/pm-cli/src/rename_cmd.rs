//! 이름 바꾸기 명령 넷(`board reid`, `board prefix …`, `config task rename`, `session rename`)이 함께 쓰는 진입과, task 와 세션의 명령.

use crate::cli::flag;
use crate::record::reason;
use crate::session_cmd::{interrupt_guard, stop};
use clap::Arg;
use pm_core::exit::{Exit, PmError};
use pm_core::rename_rules::{name_change, NameChange};
use pm_core::session_rules::project_wide_name;
use pm_core::shell_render::shlex_quote;
use pm_infra::ctx::Ctx;
use pm_infra::rename::{preview, rename, Change, Decided, Request};
use pm_infra::session_store::caller;
use pm_pycompat::pyjson::{dumps, JsonLayout};

pub(crate) fn dry_run_flag() -> Arg {
    flag("dry_run", "dry-run").help("바꿀 것과 그대로 두는 것만 보인다")
}

pub(crate) fn json_flag() -> Arg {
    flag("json", "json").requires("dry_run").help("--dry-run 의 결과를 JSON 으로 낸다")
}

/// 네 명령이 함께 쓴다. 미리보기면 보이고, 아니면 바꾸고 결과를 낸다.
pub(crate) fn run(ctx: &Ctx, request: &Request, dry_run: bool, json: bool) -> Result<Exit, PmError> {
    let done = if dry_run {
        preview(ctx, request)?
    } else {
        let guard = interrupt_guard()?;
        match rename(ctx, request, &|| guard.interrupted()) {
            Err(PmError::Reject(_)) if guard.interrupted() => return Ok(Exit::Interrupted),
            result => result?,
        }
    };
    let summary = match done {
        Ok(summary) => summary,
        Err(exit) => return Ok(exit),
    };
    if json {
        ctx.out.machine_line(&dumps(&summary.json(&request.command, !dry_run), JsonLayout::OneLine));
    } else {
        let refused = summary.is_blocked() && !dry_run;
        summary.lines(!dry_run, &request.command).iter().for_each(|line| if refused { ctx.out.err_line(line) } else { ctx.out.line(line) });
    }
    Ok(if summary.is_blocked() && !(dry_run && json) { Exit::Rejected } else { Exit::Success })
}

pub(crate) fn task_rename(ctx: &Ctx, old: &str, new: &str, dry_run: bool, json: bool) -> Result<Exit, PmError> {
    let decide = |_: &Ctx| Ok(Decided::Go(Change::Task { old: old.to_string(), new: new.to_string() }));
    run(ctx, &Request { command: format!("pm config task rename {} {}", shlex_quote(old), shlex_quote(new)), decide: &decide }, dry_run, json)
}

pub struct SessionRenameArgs {
    pub name: String,
    pub new_name: String,
    pub task: Option<String>,
    pub dry_run: bool,
    pub json: bool,
}

pub(crate) fn session_rename(ctx: &Ctx, args: &SessionRenameArgs) -> Result<Exit, PmError> {
    let SessionRenameArgs { name, new_name, task, dry_run, json } = args;
    let change = name_change(name, new_name).map_err(|why| stop(format!("{why}\n바뀐 것 없음")))?;
    let mut command = format!("pm session rename {} {}", shlex_quote(name), shlex_quote(new_name));
    command.extend(task.iter().map(|task| format!(" --task {}", shlex_quote(task))));
    let change = match change {
        NameChange::Module { old, new } => Change::Module { old, new },
        NameChange::Mark { old, new } => {
            let task = match task {
                _ if project_wide_name(&old) => String::new(),
                Some(task) => task.clone(),
                None => caller(&ctx.home, ctx.env)?.map(|row| row.task).ok_or_else(|| stop(format!("이 세션은 등록돼 있지 않아 어느 task 의 세션인지 모른다: `{command} --task <task>`\n바뀐 것 없음")))?,
            };
            Change::Mark { task, old, new }
        }
    };
    run(ctx, &Request { command, decide: &|_| Ok(Decided::Go(change.clone())) }, *dry_run, *json)
}

/// 접두의 확인처럼 다른 명령과 함께 쓰는 거절의 끝에 붙인다.
pub(crate) fn unchanged(error: PmError) -> PmError {
    match error {
        PmError::Reject(_) => PmError::Reject(format!("{}\n바뀐 것 없음", reason(&error))),
        other => other,
    }
}
