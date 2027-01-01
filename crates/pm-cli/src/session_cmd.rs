//! `pm session …` — 역할 세션의 등록, 맡기기, 편지, 제출 (ADR-0116, ADR-0117).
//!
//! 부른 세션은 도구 명령의 환경에 하네스가 둔 세션 번호로 안다. 등록하지 않은 세션은 `join` 과 도움말만 쓸 수 있다. 거절은 첫 쓰기
//! 앞에서 하고 글은 `멈춤: <까닭>` 과 다음에 칠 명령이다.

use crate::cli::{flag, value, PmCommand};
use crate::assign_plan::{dead_hint, unsubmitted_commits};
use crate::rename_cmd::{dry_run_flag, json_flag, session_rename, SessionRenameArgs};
use crate::session_full_test::cmd_watch_tests;
use crate::session_assign::{cmd_assign, passed_copies, post_known, renew_copies, AssignArgs};
use crate::session_list::cmd_list;
use crate::session_submit::{cmd_submit, SubmitArgs};
use crate::review_overlap::overlap_lines;
use crate::text_arg::read_text_arg;
use clap::{ArgAction, ArgMatches, Command};
use pm_core::bootstrap_report::posix_path_text;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::finish_rules::is_changed_test_path;
use pm_core::regression_rules::{short, TestRow, Verdict};
use pm_core::review_state::{rejected_findings, review_engine_error};
use pm_core::session_rules::{asker_name, commit_pairs, copula, join_command, mail_head, message_text_problem, named_in, notice_cleared_by_mail, parse_session_name, pm_of, previous_name, project_wide_name, session_label, split_task, quoted_command, submit_records, Mail, MailKind, SessionRole, WatchTiming, CONTENT_LIMIT_CHARS, PM_NAME, UNSUBMITTED_KEY};
use pm_core::shell_render::shlex_quote;
use pm_core::worktree_records::{Lease, OpenedBy, SessionRow, Work};
use pm_infra::clock::now_local;
use pm_infra::cluster_store::{cluster_field, BRANCH_KEY};
use pm_infra::ctx::Ctx;
use pm_infra::harness::child_env::harness_profile;
use pm_infra::doc_affected::{pages_for_work, work_touches};
use pm_infra::doc_page_store::{load_pages, module_docs};
use pm_infra::freshness_lint::DocCtx;
use pm_infra::fs::{is_absent, is_dir, is_file, read_text, FsError};
use pm_infra::areas_store::repo_ci;
use pm_infra::ci_watch::{run_ci, start_ci, CiEnd, CI_LIMIT};
use pm_infra::guard::reviewer_notes;
use pm_infra::hook_sets::wait_hook_problem;
use pm_infra::paths::{display, domain_dir, resolve_lenient, slot_path, ticket_tmp_dir};
use pm_infra::pool_store::{edit_records, Records};
use pm_infra::process::InterruptGuard;
use pm_infra::regression::{judged, shared_rows, subject, NoSubject};
use pm_infra::session_board::{copy_users, hidden_for, records_of, role_card, round_file, round_path, round_shown, shown, ticket_files, work_summary, TicketFacts};
use pm_infra::session_commit::remove_files;
use pm_infra::session_delivery::{deliver_mails, ensure_delivery};
use pm_infra::session_harness::{harness_for, unreachable_problem, Delivery, SessionError, SessionState};
use pm_infra::record_push::Recorded;
use pm_infra::session_next::{next_lines, other_lines, LABEL_WIDTH};
use pm_infra::session_previous::{asker_notice, asker_of, asking, post_question, settled, unanswered, Asking};
use pm_infra::session_store::{caller, drop_row, is_tool_env, mail, mails_after, mark_read, post, remove_session_files, sessions_in_env, take_claim, NewMail};
use pm_infra::session_watch::{ensure_watchers, run_watch};
use pm_infra::session_wake::{failed_before_joining, missed_text, Missed, reach, wait_for_mail, HarnessWatch, Reach, ReachTiming, WaitEnd, WaitFor, WaitTiming};
use pm_infra::test_copy::copy_path;
use pm_pycompat::width::pad_display;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

const CODEX: &str = "codex";
pub const SESSION_COMMAND: &str = "session";

/// `pm session …`.
pub enum SessionCommand {
    /// 하위 명령 없이 부름 — 지금 할 수 있는 일.
    Next,
    /// `task` 는 프로젝트의 세션이면 쓰지 않는다.
    Join { name: String, task: Option<String> },
    Assign(AssignArgs),
    Send { name: String, text: String, ticket: Option<String> },
    Inbox { wait: bool },
    Submit(SubmitArgs),
    Remove { paths: Vec<String> },
    List { json: bool },
    End { name: String, task: Option<String>, force: bool },
    Rename(SessionRenameArgs),
    /// 도움말에 보이지 않는 지켜보는 프로세스. 사용자가 연 창 안에서 뜨면 그 창에 메시지를 넣는 프로세스다.
    Watch { id: u64 },
    /// 도움말에 보이지 않는, 리뷰 앞의 전체 시험을 돌리는 프로세스.
    WatchTests { slot: String },
    /// 도움말에 보이지 않는, push 뒤의 CI 를 기다리는 프로세스.
    WatchCi(WatchCiArgs),
}

pub struct WatchCiArgs {
    pub task: String,
    pub repo: String,
    pub commit: String,
    pub branch: String,
    /// 릴리즈 커밋이나 태그다. 성공도 알린다.
    pub release: bool,
}

/// 여러 값을 받는 위치 인자.
fn several(id: &'static str, name: &'static str) -> clap::Arg {
    value(id).value_name(name).num_args(0..).action(ArgAction::Append)
}

/// 한 값씩 되풀이하는 옵션.
fn repeated(id: &'static str, long: &'static str) -> clap::Arg {
    value(id).long(long).value_name("경로").action(ArgAction::Append)
}

pub fn session_command() -> Command {
    let name = || value("name").value_name("이름").required(true);
    let join = Command::new("join").about("이 세션을 역할로 등록하고 맡은 일을 보인다.").arg(name().help("역할의 이름. 예: developer, developer-order, code-reviewer")).arg(value("task").long("task").value_name("task").help("일하는 task. code-reviewer 는 프로젝트에 하나라 적지 않는다"));
    let assign = Command::new("assign")
        .about("역할 세션에 일을 맡긴다. 세션이 없으면 띄운다. 글 자리의 `-` 는 표준 입력이다.")
        .arg(name().help("맡을 세션. 예: developer, architect, code-reviewer, qa, researcher"))
        .arg(several("rest", "티켓… 또는 묶음, 글").help("맡길 티켓들이나 묶음 하나, 그 뒤에 글"))
        .arg(flag("design", "design").help("developer 에게는 설계를, code-reviewer 에게는 설계의 리뷰를 맡긴다"))
        .arg(value("harness").long("harness").value_name("하네스").help("이번에 띄울 하네스(--model 과 함께)"))
        .arg(value("model").long("model").value_name("모델").help("이번에 띄울 모델(--harness 와 함께)"))
        .arg(flag("new", "new").help("같은 이름의 새 대화로 바꾼다"))
        .arg(value("user_ack").long("user-ack").value_name("저장소").help("qa 의 실제 환경 시험을 사용자가 허락했다. 값은 시험할 저장소의 이름이다"))
        .arg(flag("fork", "fork").help("쉬고 있는 developer 세션의 대화를 나눠 새 세션에 맡긴다"))
        .after_help("다른 하네스의 둘째 의견: `pm session assign code-reviewer#2 <묶음> '<글>' --harness <하네스> --model <모델>`");
    let send = Command::new("send")
        .about("다른 세션에 글을 보낸다. 글 자리의 `-` 는 표준 입력이다.")
        .arg(name().help("받는 세션. 예: pm, developer. 이 PM 홈의 다른 task 의 PM 이면 `pm@<task>` 이고, PM 과 code-reviewer 만 보낸다. code-reviewer 는 다른 세션에도 `developer@<task>` 처럼 보내고, task 를 적지 않으면 `--ticket` 의 리뷰나 지금 리뷰를 맡긴 task 다. `prev:<내 이름>` 이면 이 이름을 바로 앞에 쓰던 대화에 묻는다"))
        .arg(value("text").value_name("글").required(true).help("보낼 글"))
        .arg(value("ticket").long("ticket").value_name("T-NNNN").help("무엇에 대한 글인지 적을 티켓"));
    let inbox = Command::new("inbox").about("안 읽은 메시지를 보인다.").arg(flag("wait", "wait").help("메시지가 올 때까지 기다린다"));
    let submit = Command::new("submit")
        .about("시험하고, 자기가 고친 파일만 커밋하고, 라운드를 낸다.")
        .arg(several("rest", "티켓…, 글").help("낼 티켓과 커밋 제목. 티켓이 없으면 한 번에 맡은 것 모두. 따로 맡은 일이 둘 이상이면 적는다. code-reviewer 는 적지 않으면 지금 리뷰를 낸다"))
        .arg(repeated("add", "add").help("표시 없는 변경 가운데 자기가 바꾼 파일(되풀이)"))
        .arg(repeated("leave", "leave").help("표시 없는 변경 가운데 자기 것이 아닌 파일(되풀이)"))
        .arg(flag("commit_only", "commit-only").help("커밋만 하고 라운드는 내지 않는다"));
    let remove = Command::new("remove")
        .about("슬롯의 파일을 지우고 자기가 고친 것으로 표시한다.")
        .arg(several("paths", "경로").num_args(1..).required(true).help("지울 파일"));
    let list = Command::new("list").about("세션마다의 상태, 맡은 일, 고치는 중인 파일을 보인다.").arg(flag("json", "json").help("프로그램이 읽을 JSON 으로 낸다"));
    let end = Command::new("end")
        .about("세션을 끝내고 등록을 지운다. 사용자가 띄운 세션의 창은 끄지 않는다.")
        .arg(name().help("끝낼 세션"))
        .arg(value("task").long("task").value_name("task").help("이 세션이 등록하지 않았을 때 준다"))
        .arg(flag("force", "force").help("열린 일이 있거나 하네스를 끄지 못해도 지운다"));
    let rename = Command::new("rename")
        .about("Developer 의 모듈 이름이나 세션 이름의 `#` 뒤를 바꾼다.")
        .arg(value("name").value_name("지금 이름").required(true).help("지금 이름. 예: developer-order"))
        .arg(value("new_name").value_name("새 이름").required(true).help("새 이름. 예: developer-sales, developer-order#refund"))
        .arg(value("task").long("task").value_name("task").help("이 세션이 등록하지 않았을 때 준다"))
        .arg(dry_run_flag())
        .arg(json_flag());
    let watch_tests = Command::new("watch-tests").hide(true).arg(value("slot").required(true));
    let mut watch_ci = Command::new("watch-ci").hide(true).arg(flag("release", "release"));
    for id in ["task", "repo", "commit", "branch"] {
        watch_ci = watch_ci.arg(value(id).required(true));
    }
    let watch = Command::new("watch").hide(true).arg(value("id").required(true).value_parser(clap::value_parser!(u64)));
    Command::new(SESSION_COMMAND)
        .about("역할 세션을 띄우고 일과 메시지를 주고받는다.")
        .disable_help_subcommand(true)
        .subcommands([join, assign, send, inbox, submit, remove, list, end, rename, watch, watch_tests, watch_ci])
}

fn required(matches: &ArgMatches, id: &str) -> String {
    text(matches, id).expect("clap 이 확인한 필수 인자")
}

fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

fn list(matches: &ArgMatches, id: &str) -> Vec<String> {
    matches.get_many::<String>(id).map(|values| values.cloned().collect()).unwrap_or_default()
}

pub fn parse_session(matches: &ArgMatches) -> PmCommand {
    let Some((name, m)) = matches.subcommand() else { return PmCommand::Session(SessionCommand::Next) };
    PmCommand::Session(match name {
        "join" => SessionCommand::Join { name: required(m, "name"), task: text(m, "task") },
        "assign" => SessionCommand::Assign(AssignArgs { name: required(m, "name"), rest: list(m, "rest"), design: m.get_flag("design"), harness: text(m, "harness"), model: text(m, "model"), new: m.get_flag("new"), fork: m.get_flag("fork"), user_ack: text(m, "user_ack") }),
        "send" => SessionCommand::Send { name: required(m, "name"), text: required(m, "text"), ticket: text(m, "ticket") },
        "inbox" => SessionCommand::Inbox { wait: m.get_flag("wait") },
        "submit" => SessionCommand::Submit(SubmitArgs { rest: list(m, "rest"), add: list(m, "add"), leave: list(m, "leave"), commit_only: m.get_flag("commit_only") }),
        "remove" => SessionCommand::Remove { paths: list(m, "paths") },
        "list" => SessionCommand::List { json: m.get_flag("json") },
        "end" => SessionCommand::End { name: required(m, "name"), task: text(m, "task"), force: m.get_flag("force") },
        "rename" => SessionCommand::Rename(SessionRenameArgs { name: required(m, "name"), new_name: required(m, "new_name"), task: text(m, "task"), dry_run: m.get_flag("dry_run"), json: m.get_flag("json") }),
        "watch-tests" => SessionCommand::WatchTests { slot: text(m, "slot").expect("필수 인자") },
        "watch-ci" => SessionCommand::WatchCi(WatchCiArgs { task: required(m, "task"), repo: required(m, "repo"), commit: required(m, "commit"), branch: required(m, "branch"), release: m.get_flag("release") }),
        "watch" => SessionCommand::Watch { id: *m.get_one::<u64>("id").expect("필수 인자") },
        other => unreachable!("선언하지 않은 하위 명령 {other}"),
    })
}

/// 명령을 돌리고, 사람과 모델이 읽는 명령이면 끝에 지금 할 수 있는 일을 붙인다.
pub fn run(ctx: &Ctx, command: &SessionCommand) -> Result<Exit, PmError> {
    let exit = run_command(ctx, command)?;
    let bare = matches!(command, SessionCommand::List { json: true } | SessionCommand::Watch { .. }) || matches!(command, SessionCommand::Rename(args) if args.dry_run);
    if bare || matches!(exit, Exit::Interrupted | Exit::UsageError) {
        return Ok(exit);
    }
    let row = caller(&ctx.home, ctx.env)?;
    let joins = matches!(command, SessionCommand::Join { .. });
    // `list` 는 프로젝트의 판을 맞추지 않는 명령이다. 여기서 띄우면 뒤에서 뜬 `pm` 이 대신 맞춘다.
    let kept = if matches!(command, SessionCommand::List { .. }) { Exit::Success } else { keep_delivery(ctx, row.as_ref(), joins)? };
    if kept == Exit::Interrupted {
        return Ok(kept);
    }
    show_next(ctx, row.as_ref())?;
    if joins || matches!(command, SessionCommand::Next) {
        show_other(ctx, row.as_ref())?;
    }
    // 메시지를 받지 못하는 등록은 끝나지 않은 것이다. 다른 명령은 제 일을 마쳤다.
    Ok(if joins && kept != Exit::Success { kept } else { exit })
}

/// 이 명령을 부른 창이 메시지를 받게 한다(`ensure_delivery`). 하지 못하면 까닭을 표준 오류에 내고 그 종료 코드를 돌려준다. 부른 명령의 일은 이미
/// 끝났으므로 오류로 올리지 않는다.
pub(crate) fn keep_delivery(ctx: &Ctx, row: Option<&SessionRow>, again: bool) -> Result<Exit, PmError> {
    let Some(row) = row else { return Ok(Exit::Success) };
    let guard = interrupt_guard()?;
    let kept = ensure_delivery(ctx, row, &this_pm()?, again, &|| guard.interrupted());
    pm_infra::exit_report::report(ctx.out, &kept);
    Ok(kept.unwrap_or(Exit::Rejected))
}

fn this_pm() -> Result<PathBuf, PmError> {
    Ok(std::env::current_exe().map_err(|error| EngineError::new("OS 오류", format!("이 pm 의 자리를 읽지 못했다: {error}")))?)
}

/// 지금 할 수 있는 일을 낸다. 없으면 아무것도 내지 않는다.
pub(crate) fn show_next(ctx: &Ctx, row: Option<&SessionRow>) -> Result<(), PmError> {
    for line in next_lines(ctx, row)? {
        ctx.out.line(&line);
    }
    Ok(())
}

/// 상태와 관계없이 쓰는 명령을 낸다. `pm`, `pm session`, `pm session join`, `pm bootstrap` 의 끝이다.
pub(crate) fn show_other(ctx: &Ctx, row: Option<&SessionRow>) -> Result<(), PmError> {
    other_lines(ctx, row)?.iter().for_each(|line| ctx.out.line(line));
    Ok(())
}

/// `pm bootstrap` 과 `pm finish` 의 끝 — 그 task 의 PM 이 지금 할 수 있는 일.
pub(crate) fn show_next_for_pm(ctx: &Ctx, task: &str) -> Result<(), PmError> {
    match records_of(ctx)?.named(task, PM_NAME) {
        Some(row) => show_next(ctx, Some(row)),
        None => Ok(()),
    }
}

fn cmd_next(ctx: &Ctx) -> Result<Exit, PmError> {
    let Some(row) = caller(&ctx.home, ctx.env)? else {
        ctx.out.line("이 세션은 등록하지 않았다.");
        return Ok(Exit::Success);
    };
    let unread = mails_after(&ctx.home, row.id, row.read_to)?.len();
    let unread = if unread == 0 { "없음".to_string() } else { format!("{unread}통") };
    ctx.out.line(&format!("{} {}. 안 읽은 메시지 {unread}", session_label(&row.task, &row.name), copula(&row.name)));
    let (doing, _) = row.now_and_waiting();
    if !doing.is_empty() {
        ctx.out.line("맡은 일");
        for work in doing {
            let slot = work.slot.as_deref().map(|slot| format!(", 슬롯 {slot}")).unwrap_or_default();
            let round = work.round.as_deref().map(|round| format!(", 라운드 {}", round_shown(ctx, round))).unwrap_or_default();
            ctx.out.line(&format!("  {} {}{slot}{round}", work.target(), SessionRole::work_label(&work.role)));
        }
    }
    Ok(Exit::Success)
}

/// Codex 의 샌드박스가 읽기 전용으로 두는 홈의 파일. 앞의 것부터 있는 것을 본다.
const SANDBOX_PROBES: [&str; 4] = [".codex/config.toml", ".codex/hooks.json", ".git/HEAD", ".git/config"];

/// Codex 의 도구 명령이 샌드박스 안에서 돌면 거절한다. 기록은 써지지만 거기서 띄운 프로세스가 턴과 함께 죽어, 맡긴 일이나 보낸 글이 조용히 멈춘다.
/// 환경 변수로는 구별되지 않아, 샌드박스가 읽기 전용으로 두는 파일을 쓰기로 열어 본다(내용은 건드리지 않는다).
pub(crate) fn refuse_in_sandbox(ctx: &Ctx) -> Result<(), PmError> {
    if !sessions_in_env(ctx.env)?.iter().any(|(harness, _)| *harness == CODEX) {
        return Ok(());
    }
    let mut seen = false;
    for probe in SANDBOX_PROBES {
        match std::fs::OpenOptions::new().write(true).open(ctx.home.root.join(probe)) {
            Ok(_) => return Ok(()),
            Err(error) if matches!(error.kind(), ErrorKind::ReadOnlyFilesystem | ErrorKind::PermissionDenied) => seen = true,
            Err(_) => {}
        }
    }
    if !seen {
        return Ok(());
    }
    let argv: Vec<String> = std::iter::once("pm".to_string()).chain(std::env::args_os().skip(1).map(|word| word.to_string_lossy().into_owned())).collect();
    let command = argv.iter().map(|word| shlex_quote(word)).collect::<Vec<_>>().join(" ");
    Err(stop(format!("이 명령이 Codex 의 샌드박스 안에서 돌았다. 아무것도 쓰지 않았다. `cd`, `&&`, 환경 변수를 앞뒤에 붙이지 않고 명령 하나만 따로 부른다: `{command}`")))
}

fn run_command(ctx: &Ctx, command: &SessionCommand) -> Result<Exit, PmError> {
    if !matches!(command, SessionCommand::Next | SessionCommand::List { .. } | SessionCommand::Watch { .. }) {
        refuse_in_sandbox(ctx)?;
    }
    match command {
        SessionCommand::Next => cmd_next(ctx),
        SessionCommand::Join { name, task } => cmd_join(ctx, name, task.as_deref()),
        SessionCommand::Assign(args) => cmd_assign(ctx, args),
        SessionCommand::Send { name, text, ticket } => cmd_send(ctx, name, text, ticket.as_deref()),
        SessionCommand::Inbox { wait } => cmd_inbox(ctx, *wait),
        SessionCommand::Submit(args) => cmd_submit(ctx, args),
        SessionCommand::Remove { paths } => cmd_remove(ctx, paths),
        SessionCommand::Rename(args) => session_rename(ctx, args),
        SessionCommand::List { json } => cmd_list(ctx, *json),
        SessionCommand::End { name, task, force } => cmd_end(ctx, name, task.as_deref(), *force),
        SessionCommand::Watch { id } => cmd_watch(ctx, *id),
        SessionCommand::WatchTests { slot } => cmd_watch_tests(ctx, slot),
        SessionCommand::WatchCi(args) => cmd_watch_ci(ctx, args),
    }
}

/// CI 가 끝나기를 기다려 PM 에게 알린다. 실패와 시간 초과는 깨우고, 성공은 릴리즈일 때만 깨운다. 그 task 에 PM 이 없으면 출력 파일만 남는다.
fn cmd_watch_ci(ctx: &Ctx, args: &WatchCiArgs) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let command = repo_ci(&ctx.home, &args.repo)?.unwrap_or_default();
    let of = format!("{} {} {}", args.repo, args.branch, short(&args.commit));
    let (text, wakes) = match run_ci(ctx, &args.repo, &args.commit, &args.branch, CI_LIMIT, &|| guard.interrupted()) {
        Ok((CiEnd::Stopped, _)) => return Ok(Exit::Interrupted),
        // 먼저 뜬 프로세스가 알린다.
        Ok((CiEnd::Watched, _)) => return Ok(Exit::Success),
        Ok((CiEnd::Passed, _)) => (format!("CI 통과: {of}. `{command}`"), args.release),
        Ok((CiEnd::Failed(rc), log)) => (format!("CI 실패: {of}. `{command}` 종료 {rc}. 출력 {}", shown(ctx, &log)), true),
        Ok((CiEnd::TimedOut, log)) => (format!("CI 가 {}시간 안에 끝나지 않았다: {of}. `{command}`. 출력 {}", CI_LIMIT.as_secs() / 3600, shown(ctx, &log)), true),
        Err(error) => (format!("CI 를 기다리지 못했다: {of}. {}", problem_text(&error)), true),
    };
    let told = edit_records(&ctx.home, |records| {
        let Some(pm) = records.named(records.task_now(&args.task), PM_NAME).map(|row| row.id) else { return Ok(None) };
        let quiet = records.by_id(pm).is_some_and(|row| row.mail_to <= row.read_to.max(row.woke_to));
        let mail = post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Notice, from: None, to: pm, tickets: Vec::new(), rounds: Vec::new(), text })?;
        // 깨우지 않는 편지다. 이것만 와 있으면 기다리는 훅이 깨지 않게 깨우는 데 쓴 것으로 둔다.
        if !wakes && quiet {
            records.by_id_mut(pm).expect("방금 찾은 행").woke_to = mail.n;
        }
        Ok(Some(pm))
    })?;
    if let Some(pm) = told.filter(|_| wakes) {
        // 닫혀 있거나 바쁜 PM 은 다음에 메시지를 읽는다.
        wake_or_reason(ctx, pm)?.ok();
    }
    Ok(Exit::Success)
}

// ── 함께 쓰는 것 ──────────────────────────────────────────────────────────

/// 거절 하나.
pub(crate) fn stop(reason: impl std::fmt::Display) -> PmError {
    PmError::Reject(format!("멈춤: {reason}"))
}

/// 기록을 올리지 못한 거절에 이 명령의 지금 상태와 다음 할 일을 붙인다.
pub(crate) fn not_shared(error: PmError, state: &str) -> PmError {
    match error {
        PmError::Reject(text) => PmError::Reject(format!("{text}\n{state}. 위의 까닭을 풀고 같은 명령을 다시 부른다")),
        error => error,
    }
}

/// 다른 줄 안에 넣는 오류의 까닭.
pub(crate) fn problem_text(error: &PmError) -> &str {
    match error {
        PmError::Reject(text) => text.strip_prefix("멈춤: ").unwrap_or(text),
        PmError::Engine(error) => &error.detail,
    }
}

/// 걸린 것이 있으면 한 번에 거절한다.
pub(crate) fn stop_if_any(problems: &[String]) -> Result<(), PmError> {
    match problems {
        [] => Ok(()),
        [only] => Err(stop(only)),
        many => Err(stop(format!("{}가지가 걸린다.\n  - {}", many.len(), many.join("\n  - ")))),
    }
}

/// 확인 표시(스킬 설계 7장). 세션 번호가 없는 터미널이면 묻지 않고, 세션이면 `given` 이 `target` 과 같아야 한다.
pub(crate) fn confirmed(ctx: &Ctx, given: Option<&str>, target: &str) -> Result<bool, PmError> {
    Ok(given == Some(target) || sessions_in_env(ctx.env)?.is_empty())
}

/// 그 커밋의 CI 를 떼어 낸 프로세스가 지켜보게 한다. 지켜보지 못해도 올린 것은 그대로라 까닭만 알린다.
pub(crate) fn watch_ci_of(ctx: &Ctx, task: &str, repo: &str, commit: &str, branch: &str) -> Result<(), PmError> {
    let program = std::env::current_exe().map_err(|error| EngineError::new("OS 오류", format!("이 pm 의 자리를 읽지 못했다: {error}")))?;
    if let Err(error) = start_ci(ctx, task, repo, commit, branch, false, &program) {
        ctx.out.err_line(&format!("CI 를 지켜보지 못한다: {}", problem_text(&error)));
    }
    Ok(())
}

/// 이름표를 맞춘 출력 한 줄.
pub(crate) fn labeled(label: &str, text: &str) -> String {
    format!("  {} {text}", pad_display(label, LABEL_WIDTH))
}

/// 올린 뒤에 붙일 글. 커밋이 끝인 홈이면 그 까닭이다.
pub(crate) fn shared_note<T>(what: &str, recorded: &Recorded<T>) -> String {
    if recorded.pushed { format!(", {what}{}", recorded.note) } else { recorded.note.clone() }
}

/// 이 명령을 부른 등록된 세션. 등록하지 않았으면 거절이다.
pub(crate) fn registered(ctx: &Ctx) -> Result<SessionRow, PmError> {
    caller(&ctx.home, ctx.env)?
        .ok_or_else(|| stop("이 세션은 등록하지 않았다. 역할 세션이면 `pm session join <이름> --task <task>`, PM 이면 `pm bootstrap --task <task>`"))
}

/// 티켓 번호나 묶음 이름의 꼴인가. 글 자리의 값을 가린다.
pub(crate) fn is_target(text: &str) -> bool {
    ["T-", "C-"].iter().any(|head| text.strip_prefix(head).is_some_and(|rest| !rest.is_empty()))
        && text.chars().all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'))
}

pub(crate) fn interrupt_guard() -> Result<InterruptGuard, PmError> {
    Ok(InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?)
}

/// Ctrl+C 를 받으며 `body` 를 돌린다. 받았으면 어느 갈래로 끝나든(오류면 그 글을 쓰고) 130 이다.
pub(crate) fn interruptible(ctx: &Ctx, body: impl FnOnce(&InterruptGuard) -> Result<Exit, PmError>) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let result = body(&guard);
    if !guard.interrupted() {
        return result;
    }
    pm_infra::exit_report::report(ctx.out, &result);
    Ok(Exit::Interrupted)
}

/// 세션을 여는 명령(모르면 None). 사용자가 띄운 세션은 닫혔을 때만 준다. 도는 것을 한 번 더 열면 대화의 복사본이 생긴다.
pub(crate) fn open_command(ctx: &Ctx, row: &SessionRow, closed: bool) -> Option<String> {
    let harness = harness_for(ctx, &row.harness).ok().filter(|_| closed || row.opened_by == OpenedBy::Pm)?;
    harness.open_command(row)
}

/// 열린 일이 있는 세션을 지켜보는 프로세스를 띄운다. 이미 있으면 아무것도 하지 않는다.
pub(crate) fn watch_over(ctx: &Ctx, task: &str) -> Result<(), PmError> {
    ensure_watchers(ctx, task, &this_pm()?)
}

/// 띄우거나 깨우지 못한 것.
pub(crate) enum Unreached {
    /// Ctrl+C. 종료 130 이다.
    Interrupted,
    Reason(String),
}

/// 받는 세션을 깨운다. 깨우지 못했으면 까닭 글이다.
pub(crate) fn wake_or_reason(ctx: &Ctx, id: u64) -> Result<Result<Reach, Unreached>, PmError> {
    let missed = match reach(ctx, id, &ReachTiming::standard())? {
        Ok(reached) => return Ok(Ok(reached)),
        Err(Missed::Interrupted) => return Ok(Err(Unreached::Interrupted)),
        Err(missed) => missed,
    };
    let records = records_of(ctx)?;
    let row = records.by_id(id).ok_or_else(|| EngineError::new("값 오류", format!("세션 {id} 이 기록에 없다")))?;
    Ok(Err(Unreached::Reason(missed_text(&missed, row, open_command(ctx, row, false).as_deref()))))
}

/// 바로 읽지 않는 길에 붙이는 말.
pub(crate) fn reach_note(reached: Reach) -> &'static str {
    match reached {
        Reach::Resumed => " (멈춘 세션을 이어 열었다)",
        Reach::OnJoin => " (등록할 때 읽는다)",
        Reach::Waiting | Reach::Working | Reach::Delivered => "",
    }
}

// ── 맡은 일 보이기 ────────────────────────────────────────────────────────

/// 상한까지만 내용을 싣는 자리.
pub(crate) struct Content {
    left: usize,
    /// 하네스가 도구 출력의 가운데를 자르면, 자르지 않는 바이트 수에서 남은 것.
    bytes_left: Option<usize>,
}

/// 상한이 있는 하네스에서 끝에 붙는 안내의 자리.
const CLOSING_BYTES: usize = 2_000;

impl Content {
    pub(crate) fn new(ctx: &Ctx, row: &SessionRow) -> Content {
        let limit = harness_for(ctx, &row.harness).ok().and_then(|harness| harness.can(row).output_bytes);
        Content { left: CONTENT_LIMIT_CHARS, bytes_left: limit.map(|limit| limit.saturating_sub(CLOSING_BYTES)) }
    }

    /// `text` 를 실을 수 있으면 그만큼 줄이고 참이다.
    fn take(&mut self, text: &str) -> bool {
        let count = text.chars().count();
        if count > self.left || !self.fits(text) {
            return false;
        }
        self.left -= count;
        self.spend(text);
        true
    }

    fn fits(&self, text: &str) -> bool {
        self.bytes_left.is_none_or(|left| text.len() < left)
    }

    /// 언제나 내는 줄이 쓴 자리.
    fn spend(&mut self, text: &str) {
        self.bytes_left = self.bytes_left.map(|left| left.saturating_sub(text.len() + 1));
    }

    /// 언제나 내는 줄.
    fn line(&mut self, ctx: &Ctx, text: &str) {
        self.spend(text);
        ctx.out.line(text);
    }

    /// 파일의 제목 줄과 내용. 길면 경로만, 없으면 없다고 적는다.
    pub(crate) fn file(&mut self, path: &Path, shown: &str) -> Result<Vec<String>, EngineError> {
        let text = match read_text(path) {
            Ok(text) => text,
            Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(vec![format!("=== {shown} (없음)")]),
            Err(error) => return Err(error.into()),
        };
        if !self.take(&text) {
            return Ok(vec![format!("=== {shown} (길어서 싣지 않음. 직접 읽는다)")]);
        }
        Ok(vec![format!("=== {shown}"), text.trim_end().to_string()])
    }
}

/// 티켓마다의 임시 폴더 한 줄. 종결이 지운다.
pub(crate) fn tmp_folder_line<'t>(ctx: &Ctx, tickets: impl Iterator<Item = &'t str>) -> Option<String> {
    let mut folders: Vec<String> = tickets.map(|ticket| shown(ctx, &ticket_tmp_dir(&ctx.home, ticket))).collect();
    folders.dedup();
    (!folders.is_empty()).then(|| format!("  임시 폴더 {} (묶음을 닫을 때 지운다)", folders.join(", ")))
}

/// 한 번에 맡은 일들의 요약 줄. 리뷰와 시험이면 볼 범위가, 리뷰면 사본과 볼 곳이 이어진다.
fn work_lines(ctx: &Ctx, records: &Records, row: &SessionRow, works: &[Work]) -> Result<Vec<String>, PmError> {
    let (mut lines, hidden) = (Vec::new(), hidden_for(ctx, row, works)?);
    for work in works {
        lines.extend(work_summary(ctx, records, row, work, &hidden)?);
    }
    lines.extend(tmp_folder_line(ctx, works.iter().filter_map(|work| work.ticket.as_deref())));
    let Some(work) = works.first().filter(|work| [SessionRole::CodeReviewer, SessionRole::Qa].iter().any(|role| role.as_str() == work.role)) else { return Ok(lines) };
    let mut tickets = Vec::new();
    for ticket in works.iter().filter_map(|work| work.ticket.as_deref()) {
        tickets.extend(TicketFacts::load(ctx, ticket)?.ok());
    }
    let (Some(cluster), Some(slot)) = (work.cluster.clone().or_else(|| tickets.first().map(|ticket| ticket.cluster.clone())), &work.slot) else { return Ok(lines) };
    let tree = slot_path(&ctx.home, slot);
    let rejections = |lines: &mut Vec<String>| -> Result<(), PmError> {
        for ticket in &tickets {
            match readable_rejections(ticket)? {
                Ok(found) => lines.extend(found.iter().map(|(id, reason)| format!("  받아들여지지 않은 지적: {} {id}. {reason}", ticket.id))),
                // 리뷰하는 세션은 티켓을 고칠 수 없다. 나머지는 모두 보인다.
                Err(reason) => lines.push(format!("  받아들여지지 않은 지적: {} 의 판정을 읽을 수 없다({reason}). PM 에게 알린다: `pm session send pm '<글>'`", ticket.id)),
            }
        }
        Ok(())
    };
    let designs = designs_to_review(ctx, works)?;
    if !designs.is_empty() {
        lines.extend(designs.iter().map(|round| format!("  설계: {}", round_shown(ctx, round))));
        if let Some(lease) = records.lease(slot) {
            let mut files: Vec<String> = Vec::new();
            for ticket in &tickets {
                files.extend(ticket_files(ctx, ticket, &lease.repo, &tree)?.0);
            }
            files.sort_unstable();
            files.dedup();
            lines.extend(overlap_lines(ctx, records, &cluster, slot, &files)?);
        }
        rejections(&mut lines)?;
        return Ok(lines);
    }
    let range = match change_range(ctx, &cluster, &tree)? {
        Ok(range) => range,
        Err(problem) => {
            lines.push(format!("  범위: {problem}"));
            return Ok(lines);
        }
    };
    let quoted = |path: &Path| shlex_quote(&posix_path_text(path));
    lines.push(format!("  범위: git -C {} diff {range}", quoted(&tree)));
    lines.extend(test_lines(ctx, work, &cluster, &tree)?);
    if work.role == SessionRole::CodeReviewer.as_str() {
        let copy = copy_path(&ctx.home, slot);
        if is_dir(&copy).map_err(EngineError::from)? {
            let commit = git_text(ctx, &copy, &["rev-parse", "--short", "HEAD"])?;
            let user = copy_users(records).into_iter().find(|(used, _)| used == slot).filter(|(_, id)| *id != row.id).and_then(|(_, id)| records.by_id(id));
            let how = user.map_or("결함을 넣어 볼 때는 슬롯이 아니라 여기에 넣는다".to_string(), |user| format!("먼저 맡은 {} 가 쓰는 중이라 그 리뷰가 끝날 때까지는 읽기만 한다", user.name));
            lines.push(format!("  시험 사본: {} (커밋 {}). {how}", quoted(&copy), commit.trim()));
        }
        let changed = git_text(ctx, &tree, &["diff", "--name-only", "--no-renames", "-z", &range])?;
        let changed: Vec<String> = changed.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect();
        lines.extend(places_to_look(ctx, &tree, &range, &changed, &tickets)?);
        lines.extend(overlap_lines(ctx, records, &cluster, slot, &changed)?);
        rejections(&mut lines)?;
    }
    Ok(lines)
}

/// 전체 시험의 판정과 그 앞의 실패, 제출을 거치지 않은 커밋. 리뷰에는 맡길 때 적은 커밋만 보인다.
fn test_lines(ctx: &Ctx, work: &Work, cluster: &str, tree: &Path) -> Result<Vec<String>, PmError> {
    let mut lines = Vec::new();
    match subject(ctx, tree, "HEAD")? {
        Ok(subject) => {
            let verdict = judged(ctx, &subject)?;
            lines.push(format!("  전체 시험: {}", subject.verdict_text(&verdict)));
            if let Verdict::Passed(TestRow { after_failure: Some(reason), at, .. }) = &verdict {
                lines.push(format!("  다시 돌린 까닭: {reason} ({at})"));
            }
        }
        Err(NoSubject::NotATarget) => lines.push("  전체 시험: 시험할 저장소가 아니다".into()),
        Err(NoSubject::Refused(reason)) => lines.push(format!("  전체 시험: {reason}")),
    }
    for row in shared_rows(ctx, cluster)?.iter().filter(|row| !row.passed && !row.head.is_empty()) {
        lines.push(format!("  전체 시험이 실패한 적: 커밋 {} 종료 {} ({}). 커밋할 때의 시험은 통과했다", short(&row.head), row.rc, row.at));
    }
    let assigned: Option<Vec<(String, String)>> = (work.role == SessionRole::CodeReviewer.as_str()).then(|| commit_pairs(work.extra(UNSUBMITTED_KEY)).unwrap_or_default());
    match unsubmitted_commits(ctx, cluster, tree)? {
        Ok(found) => {
            let found = found.iter().filter(|commit| assigned.as_ref().is_none_or(|assigned| assigned.iter().any(|(sha, _)| *sha == commit.sha)));
            lines.extend(found.map(|commit| format!("  제출을 거치지 않은 커밋: {}", commit.shown())));
        }
        Err(problem) => lines.push(format!("  제출을 거치지 않은 커밋: 알 수 없다. {problem}")),
    }
    Ok(lines)
}

/// 이 일들이 볼 설계 라운드(`<티켓>/<파일>`)들. 설계의 리뷰가 아니면 없다.
fn designs_to_review(ctx: &Ctx, works: &[Work]) -> Result<Vec<String>, PmError> {
    let mut found = Vec::new();
    for work in works.iter().filter(|work| work.role == SessionRole::CodeReviewer.as_str()) {
        let (Some(id), Some(round)) = (&work.ticket, &work.round) else { continue };
        let Ok(ticket) = TicketFacts::load(ctx, id)? else { continue };
        found.extend(ticket.reviewed_design(round_file(round)).map(|design| format!("{id}/{}", design.file_name)));
    }
    Ok(found)
}

/// 이 티켓에서 PM 이 받아들이지 않은 지적의 번호와 까닭. 판정 블록을 읽을 수 없으면 그 까닭이다. 너무 깊은 JSON 은 엔진 오류다.
pub(crate) fn readable_rejections(ticket: &TicketFacts) -> Result<Result<Vec<(String, String)>, String>, PmError> {
    match rejected_findings(&ticket.text, &ticket.rounds) {
        Err(error) if error.json_too_deep => Err(review_engine_error(error).into()),
        found => Ok(found.map_err(|error| error.message)),
    }
}

/// `볼 곳` 에 이름을 적는 지운 시험 파일의 수.
const DELETED_TESTS_SHOWN: usize = 10;

/// 리뷰가 볼 곳을 정하는 데 쓸 사실. `changed` 는 그 범위에서 바뀐 파일들이다. 해당하는 것이 없으면 줄이 없다.
fn places_to_look(ctx: &Ctx, tree: &Path, range: &str, changed: &[String], tickets: &[TicketFacts]) -> Result<Option<String>, PmError> {
    let mut facts = Vec::new();
    if !changed.iter().any(|path| is_changed_test_path(path)) {
        facts.push("시험 파일의 변경이 없음".to_string());
    }
    if !tickets.iter().any(|ticket| ticket.last_submitted(SessionRole::Qa.as_str()).is_some()) {
        facts.push("QA 라운드가 없음".to_string());
    }
    let mut untested: Vec<String> = tickets.iter().flat_map(|ticket| &ticket.rounds).flat_map(|round| submit_records(&round.text)).flat_map(|record| record.no_tests()).collect();
    untested.sort_unstable();
    untested.dedup();
    if !untested.is_empty() {
        facts.push(format!("시험이 없는 모듈: {}", untested.join(", ")));
    }
    // 시험에서 시험으로 이름만 바꾼 파일은 지운 것이 아니다. 시험이 아닌 자리로 옮긴 것은 옛 이름을 싣는다.
    let status = git_text(ctx, tree, &["diff", "--name-status", "-M", "--diff-filter=DR", "-z", range])?;
    let mut fields = status.split('\0').filter(|field| !field.is_empty());
    let mut gone = Vec::new();
    while let (Some(kind), Some(old)) = (fields.next(), fields.next()) {
        let moved_out = !kind.starts_with('R') || fields.next().is_some_and(|new| !is_changed_test_path(new));
        if moved_out && is_changed_test_path(old) {
            gone.push(old);
        }
    }
    // git 은 이름을 바꾼 것을 새 이름의 차례로 낸다.
    gone.sort_unstable();
    // 경로를 쉼표로 늘어놓으므로 마지막에 둔다. 많으면 뒤의 역할 카드가 출력 상한에 밀린다.
    if !gone.is_empty() {
        let shown = gone.len().min(DELETED_TESTS_SHOWN);
        let rest = if gone.len() > shown { format!(" 외 {}개", gone.len() - shown) } else { String::new() };
        facts.push(format!("지운 시험 파일: {}{rest}", gone[..shown].join(", ")));
    }
    Ok((!facts.is_empty()).then(|| format!("  볼 곳: {}", facts.join(", "))))
}

fn git_text(ctx: &Ctx, tree: &Path, args: &[&str]) -> Result<String, PmError> {
    let found = ctx.git.run(tree, args, &[], Some(pm_infra::git::BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?;
    if found.code != 0 {
        return Err(pm_infra::git::called_process_error(tree, args, &found).into());
    }
    Ok(found.stdout)
}

/// 묶음이 바꾼 범위(`<갈라진 커밋>..<묶음 브랜치>`). 정할 수 없으면 까닭이다.
pub(crate) fn change_range(ctx: &Ctx, cluster: &str, tree: &Path) -> Result<Result<String, String>, PmError> {
    let branch = cluster_field(&ctx.home, cluster, BRANCH_KEY, ctx.out)?;
    let base = cluster_field(&ctx.home, cluster, "base_branch", ctx.out)?;
    let (Some(branch), Some(base)) = (branch, base) else { return Ok(Err(format!("묶음 기록 {cluster} 에 branch 나 base_branch 가 없어 정할 수 없다"))) };
    Ok(Ok(format!("{}..{branch}", git_text(ctx, tree, &["merge-base", &base, &branch])?.trim())))
}

/// 맡은 일에 내용으로 실을 파일들. 맡은 라운드, 리뷰할 설계, 자기 모듈 문서(QA 는 QA 문서), 맡은 문서, Developer 면 티켓의 touches 가 드는 문서. 같은 파일은
/// 한 번이다.
fn work_files(ctx: &Ctx, records: &Records, row: &SessionRow, works: &[Work]) -> Result<Vec<PathBuf>, PmError> {
    let mut files: Vec<PathBuf> = works.iter().filter_map(|work| work.round.as_deref()).map(|round| round_path(ctx, round)).collect();
    files.extend(designs_to_review(ctx, works)?.iter().map(|round| round_path(ctx, round)));
    files.extend(works.iter().filter_map(|work| work.doc.as_deref()).map(|doc| ctx.home.root.join(doc)));
    let name = parse_session_name(&row.name).ok();
    let role = name.as_ref().map(|name| name.role);
    if !matches!(role, Some(SessionRole::Developer | SessionRole::Qa)) || works.iter().all(|work| work.ticket.is_none()) {
        return Ok(files);
    }
    let modules = module_docs(&ctx.home)?;
    let doc_ctx = DocCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
    let pages = load_pages(&domain_dir(&ctx.home), ctx.out)?;
    let mut docs = Vec::new();
    for work in works {
        let (Some(ticket), Some(slot)) = (&work.ticket, &work.slot) else { continue };
        let Some(repo) = records.lease(slot).map(|lease| lease.repo.as_str()) else { continue };
        let own = match name.as_ref().and_then(|name| name.module.as_deref()) {
            Some(module) => modules.named(repo, module),
            None if role == Some(SessionRole::Qa) => modules.qa(repo),
            None => None,
        };
        docs.extend(own.map(|doc| ctx.home.root.join(&doc.path)));
        if role == Some(SessionRole::Developer) {
            if let Ok(facts) = TicketFacts::load(ctx, ticket)? {
                let touches = work_touches(&doc_ctx, &facts.touches()?)?;
                docs.extend(pages_for_work(&doc_ctx, &touches.paths, repo, &slot_path(&ctx.home, slot), &pages)?.into_iter().map(|page| page.path.clone()));
            }
        }
    }
    for doc in docs {
        if !files.contains(&doc) {
            files.push(doc);
        }
    }
    Ok(files)
}

// ── join ─────────────────────────────────────────────────────────────────

/// 등록 기록이 이 프로세스의 것인지 본다. 프로젝트의 세션에는 task 를 보지 않는다.
fn cmd_join(ctx: &Ctx, name: &str, task: Option<&str>) -> Result<Exit, PmError> {
    let parsed = parse_session_name(name).map_err(stop)?;
    let project_wide = parsed.role.project_wide();
    let task = match task {
        _ if project_wide => "",
        Some(task) => task,
        None => {
            let open = if parsed.role.is_pm() { "pm bootstrap --task <task>".to_string() } else { join_command(name, "<task>") };
            ctx.out.err_line(&format!("사용법: `{open}`. task 없이 등록하는 이름은 {} 다", SessionRole::CodeReviewer.as_str()));
            return Ok(Exit::UsageError);
        }
    };
    if parsed.role.is_pm() {
        return Err(stop(format!("PM 은 `pm bootstrap --task {task}` 으로 연다")));
    }
    let records = records_of(ctx)?;
    let known_task = |records: &Records| project_wide || records.tasks.iter().any(|known| known.name == task);
    if !known_task(&records) {
        return Err(stop(format!("task {task} 가 없다. PM 세션에서 `pm bootstrap --task {task}` 으로 먼저 연다")));
    }
    let taken = match &parsed.module {
        Some(module) => module_docs(&ctx.home)?.docs.into_iter().find(|doc| doc.qa && doc.name == *module),
        None => None,
    };
    if let Some(doc) = taken {
        return Err(stop(format!("{} 는 QA 의 몫을 적은 문서다. QA 로 등록한다: `pm session join qa --task {task}`", doc.path)));
    }
    let claim = take_claim(&ctx.home, task, name)?.ok_or_else(|| {
        stop(format!(
            "이 세션에서 검사 훅이 돌지 않았다. 하네스가 이 폴더({})를 믿게 하고, 세션을 새로 열어 같은 명령을 다시 부른다",
            display(&ctx.home.root)
        ))
    })?;
    let numbers = sessions_in_env(ctx.env)?;
    if !numbers.is_empty() && !numbers.iter().any(|(_, session)| *session == claim.session) {
        return Err(stop("검사 훅이 본 세션과 이 명령의 세션이 다르다. 이 세션의 도구에서 같은 명령을 다시 부른다"));
    }
    if resolve_lenient(Path::new(&claim.hook_home))? != resolve_lenient(&ctx.home.root)? {
        return Err(stop(format!(
            "이 세션의 훅은 {} 을 본다. PM 홈 {} 에서 세션을 새로 열어 등록한다",
            claim.hook_home,
            display(&ctx.home.root)
        )));
    }
    if let Some(problem) = wait_hook_problem(&ctx.home.root, &claim.harness)? {
        return Err(stop(problem));
    }
    // 앞 대화가 닫힌 이름을 이어받은 세션은 사용자가 연 것이다.
    let launched = records.named(task, name).is_some_and(|row| row.opened_by == OpenedBy::Pm && (row.session.is_empty() || row.session == claim.session));
    if let Some(problem) = unreachable_problem(ctx, &claim, if launched { OpenedBy::Pm } else { OpenedBy::User })? {
        return Err(stop(problem));
    }
    // 같은 이름의 다른 대화가 닫혔는지는 잠금 밖에서 묻는다. 하네스가 답하는 동안 다른 세션의 기록을 막지 않는다.
    let known = records.named(task, name).filter(|row| !row.session.is_empty() && row.session != claim.session);
    if let Some(row) = known {
        let state = harness_for(ctx, &row.harness).and_then(|harness| harness.state(row));
        if !matches!(state, Ok(SessionState::Closed)) {
            let shown = match &state {
                Err(error) => format!("상태를 알 수 없다 ({error})"),
                Ok(SessionState::Unknown(reason)) => format!("살아 있는지 알 수 없다. {reason}"),
                Ok(_) => "살아 있다".to_string(),
            };
            return Err(stop(format!("같은 이름의 세션이 {shown}. 끝내려면 `pm session end {name}`")));
        }
    }
    let closed_session = known.map(|row| row.session.clone());
    let joined = now_local(ctx.clock)?;
    let row = edit_records(&ctx.home, |records| {
        if !known_task(records) {
            return Err(stop(format!("그 사이에 task {task} 의 이름이 {} 로 바뀌었다. 다시 부른다: `pm session join {name} --task {}`", records.task_now(task), shlex_quote(records.task_now(task)))));
        }
        if let Some(other) = records.by_session(&claim.session).filter(|row| row.task != task || row.name != name) {
            return Err(stop(format!("이 세션은 이미 {} 로 등록돼 있다", session_label(&other.task, &other.name))));
        }
        let id = match records.named(task, name) {
            Some(row) => row.id,
            None => records.add_session(SessionRow::new(task, name, &claim.harness, OpenedBy::User, joined.clone())),
        };
        let row = records.by_id_mut(id).expect("방금 찾거나 만든 행");
        if row.session != claim.session {
            if !row.session.is_empty() && closed_session.as_deref() != Some(row.session.as_str()) {
                return Err(stop(format!("그 사이에 다른 세션이 {name} 로 등록했다")));
            }
            if !row.session.is_empty() {
                // 닫힌 대화를 사용자가 연 새 세션이 이어받았다.
                row.leave(None);
                (row.opened_by, row.model, row.reasoning) = (OpenedBy::User, None, None);
            }
            if row.opened_by == OpenedBy::User {
                row.permission = claim.permission.clone();
            }
            row.harness = claim.harness.clone();
            row.session = claim.session.clone();
            // 열린 리뷰를 맡긴 뒤에 온 글은 앞 대화가 읽었어도 새 대화가 다시 읽는다.
            if let Some(first) = row.work.iter().map(|work| work.message).min().filter(|_| project_wide) {
                row.read_to = row.read_to.min(first - 1);
            }
        }
        row.joined = joined.clone();
        Ok(row.clone())
    })?;
    let place = if project_wide { "이 프로젝트의 세션".to_string() } else { format!("task {task}") };
    ctx.out.line(&format!("{name} 로 등록했다 (등록 번호 {}, {place}, {}).", row.id, row.harness));
    for line in covered_lines(ctx, &records_of(ctx)?, &row, parsed.module.as_deref())? {
        ctx.out.line(&line);
    }
    show_joined_work(ctx, &row)
}

/// 창 안의 프로세스가 메시지를 넣어 주는 세션인가. 기다리는 명령이 돌면 그 프로세스를 밀어낸다.
fn receives_by_itself(ctx: &Ctx, row: &SessionRow) -> Result<bool, PmError> {
    match harness_for(ctx, &row.harness) {
        Ok(harness) => Ok(harness.can(row).delivery == Delivery::FromInside),
        Err(SessionError::Engine(error)) => Err(error.into()),
        Err(error) => Err(stop(error.to_string())),
    }
}

/// 모듈 Developer 와 QA 가 고칠 수 있는 파일. 슬롯의 열린 일이 있으면 맡길 때의 범위이고, 없으면 지금 문서의 것이다.
fn covered_lines(ctx: &Ctx, records: &Records, row: &SessionRow, module: Option<&str>) -> Result<Vec<String>, PmError> {
    let qa = row.name.split('#').next() == Some(SessionRole::Qa.as_str());
    if !qa && module.is_none() {
        return Ok(Vec::new());
    }
    let shared = if qa { "" } else { " 와 공용 파일" };
    let mut lines: Vec<String> = Vec::new();
    for work in row.work.iter().filter(|work| !work.covers.is_empty()) {
        let Some(lease) = work.slot.as_deref().and_then(|slot| records.lease(slot)) else { continue };
        let line = format!("  맡은 파일 {}: {}{shared}", lease.repo, work.covers.join(" "));
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    if !lines.is_empty() {
        return Ok(lines);
    }
    let docs = module_docs(&ctx.home)?.docs;
    let mine: Vec<String> = docs
        .iter()
        .filter(|doc| if qa { doc.qa } else { !doc.qa && module == Some(&doc.name) })
        .map(|doc| format!("  맡은 파일 {}: {}{shared}", doc.repo, doc.covers.join(" ")))
        .collect();
    if !mine.is_empty() || qa {
        return Ok(mine);
    }
    let names: Vec<&str> = docs.iter().filter(|doc| !doc.qa).map(|doc| doc.name.as_str()).collect();
    Ok(vec![format!("  모듈 {} 의 문서가 없다. 있는 모듈: {}", module.unwrap_or_default(), if names.is_empty() { "없음".into() } else { names.join(", ") })])
}

/// 등록한 세션이 이어받는 것 — 지금 할 일과 그 글, 라운드와 역할 카드, 그 밖의 안 읽은 메시지. 하네스가 자르는 길이를 넘는 메시지는 안 읽은 채로
/// 두어 `inbox` 가 잇는다.
fn show_joined_work(ctx: &Ctx, row: &SessionRow) -> Result<Exit, PmError> {
    let mut content = Content::new(ctx, row);
    let records = records_of(ctx)?;
    let mut files = Vec::new();
    let (doing, _) = row.now_and_waiting();
    if doing.is_empty() {
        content.line(ctx, "맡은 일 없음");
    } else {
        content.line(ctx, &format!("맡은 일 {}건", doing.len()));
        for works in doing.chunk_by(|work, next| work.message == next.message) {
            for line in work_lines(ctx, &records, row, works)? {
                content.line(ctx, &line);
            }
            if let Some(mail) = mail(&ctx.home, works[0].message)? {
                content.line(ctx, &format!("  글: {}", mail.text));
            }
            files.extend(work_files(ctx, &records, row, works)?);
        }
    }
    files.push(role_card(ctx, &row.name));
    let notes = reviewer_notes(&ctx.home);
    if row.project_wide() && is_file(&notes).map_err(EngineError::from)? {
        files.push(notes);
    }
    let mut seen = Vec::new();
    for path in files {
        if !seen.contains(&path) {
            content.file(&path, &shown(ctx, &path))?.iter().for_each(|line| ctx.out.line(line));
            seen.push(path);
        }
    }
    // 프로젝트의 세션이 맡은 리뷰는 위나 다음 할 일에 나온다. 거기에 없는 것은 냈거나 거둔 리뷰다.
    let assigned = |mail: &Mail| mail.kind == MailKind::Assign && (row.project_wide() || row.work.iter().any(|work| work.message == mail.n));
    let unread: Vec<Mail> = mails_after(&ctx.home, row.id, row.read_to)?.into_iter().filter(|mail| !assigned(mail)).collect();
    let mut read = row.mail_to;
    for (index, mail) in unread.iter().enumerate() {
        let head = mail_head(mail, &row.task);
        if !content.fits(&format!("{head}\n{}", mail.text)) {
            ctx.out.line(&format!("남은 메시지 {}통. `pm session inbox` 로 읽는다", unread.len() - index));
            read = mail.n - 1;
            break;
        }
        content.line(ctx, &head);
        content.line(ctx, &mail.text);
    }
    mark_read(&ctx.home, row.id, read)?;
    Ok(Exit::Success)
}

// ── send, inbox ──────────────────────────────────────────────────────────

/// 프로젝트의 세션은 어느 task 의 세션에나 보낸다. task 를 적지 않으면 `--ticket` 의 티켓을 맡은 리뷰, 그런 리뷰가 없으면 지금 리뷰를 맡긴 task 다.
fn cmd_send(ctx: &Ctx, name: &str, text: &str, ticket: Option<&str>) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let sender = registered(ctx)?;
    let text = read_text_arg(text)?;
    if let Some(of) = asker_name(name).filter(|_| !sender.is_previous()) {
        return ask_previous(ctx, &guard, &sender, of, &text, ticket);
    }
    let mut problems: Vec<String> = message_text_problem(&text).into_iter().collect();
    let records = records_of(ctx)?;
    let (role, task) = split_task(name);
    if sender.is_previous() {
        let asker = asker_of(&ctx.home, &records, &sender)?.ok_or_else(|| stop("물은 세션이 끝났다. 더 할 일이 없다"))?;
        if role != asker.name || task.is_some_and(|task| task != asker.task) {
            return Err(stop(format!("앞 대화는 물은 세션에만 답한다: `pm session send {} '<답>'`", asker.name)));
        }
    }
    let project_wide = sender.project_wide();
    let about = || sender.work.iter().find(|work| ticket.is_some() && work.ticket.as_deref() == ticket).or(sender.work.first());
    let task = task.or_else(|| if project_wide { records.work_task(&sender, about()?) } else { Some(&sender.task) });
    let reachable = || {
        let rows: Vec<String> = if project_wide {
            records.sessions.iter().filter(|row| row.id != sender.id && !row.is_previous()).map(|row| if row.project_wide() { row.name.clone() } else { named_in(&row.name, &row.task) }).collect()
        } else {
            records.sessions_of(&sender.task).filter(|row| row.id != sender.id && !row.is_previous()).map(|row| row.name.clone()).collect()
        };
        if rows.is_empty() { "없음".to_string() } else { rows.join(", ") }
    };
    // 다른 프로젝트의 세션에게는 task 가 없어도 보낸다.
    if task.is_none() && records.named("", role).is_none() {
        problems.push(format!("맡은 리뷰가 없어 어느 task 의 {role} 인지 모른다. task 를 적는다: `pm session send {} '<글>'`. 보낼 수 있는 이름: {}", named_in(role, "<task>"), reachable()));
        stop_if_any(&problems)?;
    }
    let task = task.unwrap_or_default();
    let elsewhere = !project_wide && task != sender.task;
    if elsewhere && !sender.is_pm() {
        problems.push(format!("다른 task 의 PM 에게는 PM 이 보낸다. 부탁한다: `pm session send {PM_NAME} '<부탁>'`"));
    } else if elsewhere && role != PM_NAME {
        problems.push(format!("다른 task 에서는 PM 에게만 보낸다: `pm session send {} '<글>'`", pm_of(task)));
    }
    let to = match records.named(task, role) {
        Some(row) if row.id == sender.id => {
            problems.push("자기에게는 보내지 않는다".into());
            None
        }
        Some(row) => Some(row.clone()),
        None if elsewhere => {
            let open: Vec<String> = records.sessions.iter().filter(|row| row.is_pm() && row.task != sender.task).map(|row| pm_of(&row.task)).collect();
            problems.push(format!("{task} 에 PM 이 없다. 보낼 수 있는 PM: {}", if open.is_empty() { "없음".into() } else { open.join(", ") }));
            None
        }
        None => {
            let place = if project_wide { task } else { &sender.task };
            problems.push(format!("{place} 에 {name} 세션이 없다. 있는 세션: {}", reachable()));
            None
        }
    };
    if let Some(ticket) = ticket {
        problems.extend(TicketFacts::load(ctx, ticket)?.err());
    }
    stop_if_any(&problems)?;
    let to = to.expect("걸린 것이 없으면 받는 세션이 있다");
    if let Some(reason) = failed_before_joining(ctx, &to)? {
        return Err(stop(format!("메시지를 보내지 않았다. {reason}")));
    }
    if guard.interrupted() {
        return Ok(Exit::Interrupted);
    }
    let sent = edit_records(&ctx.home, |records| {
        // 답은 온 물음을 모두 읽고 쓴 것이어야 한다. 쓰는 사이에 물음이 더 왔거나 끝났을 수 있어 여기서 본다.
        match records.by_id(sender.id).filter(|_| sender.is_previous()) {
            None if sender.is_previous() => return Err(stop("그 사이에 물음이 끝났다. 더 할 일이 없다")),
            Some(now) if now.mail_to > now.read_to => return Err(stop("읽지 않은 물음이 있다. `pm session inbox` 로 읽고 함께 답한다")),
            _ => {}
        }
        post(&ctx.home, ctx.clock, records, NewMail {
            kind: MailKind::Message,
            from: Some(&sender),
            to: to.id,
            tickets: ticket.map(str::to_string).into_iter().collect(),
            rounds: Vec::new(),
            text: text.clone(),
        })
    })?;
    watch_over(ctx, &to.task)?;
    let hint = (!sender.is_previous() && !to.is_pm() && to.work.is_empty()).then_some("받는 세션에 맡은 일이 없다. 코드 변경이 필요하면 PM 에게 맡겨 달라고 한다.");
    let exit = match wake_or_reason(ctx, to.id)? {
        Ok(reached) => {
            ctx.out.line(&format!("보냄: 메시지 {} → {name}{}", sent.n, reach_note(reached)));
            if let Some(hint) = dead_hint(&to).filter(|_| reached == Reach::OnJoin) {
                ctx.out.line(&hint);
            }
            Exit::Success
        }
        Err(Unreached::Interrupted) => {
            ctx.out.line(&format!("저장: 메시지 {} → {name}", sent.n));
            return Ok(Exit::Interrupted);
        }
        Err(Unreached::Reason(reason)) => {
            ctx.out.line(&format!("저장: 메시지 {} → {name}", sent.n));
            ctx.out.err_line(&format!("멈춤: {reason}"));
            Exit::Rejected
        }
    };
    if let Some(hint) = hint {
        ctx.out.line(hint);
    }
    Ok(exit)
}

/// 앞 대화에 묻는다. 물을 수 없거나 이어 열지 못하면 까닭과 종료 1 이고 이번에 만든 행이 남지 않는다.
fn ask_previous(ctx: &Ctx, guard: &InterruptGuard, sender: &SessionRow, of: &str, text: &str, ticket: Option<&str>) -> Result<Exit, PmError> {
    let refused = |reason: String| stop(format!("앞 대화에 물을 수 없다. {reason}"));
    let mut problems: Vec<String> = message_text_problem(text).into_iter().collect();
    if of != sender.name {
        problems.push(format!("앞 대화에는 그 이름을 지금 쓰는 세션만 묻는다. 이 세션은 `pm session send {} '<물음>'` 로 묻는다", previous_name(&sender.name)));
    }
    if let Some(ticket) = ticket {
        problems.extend(TicketFacts::load(ctx, ticket)?.err());
    }
    stop_if_any(&problems)?;
    match asking(ctx, &records_of(ctx)?, sender)? {
        Asking::Nothing => return Err(refused(format!("이 PC 에 {of} 의 앞 대화가 없다. 기록으로 이어 간다"))),
        Asking::Refused(reason) => return Err(refused(reason)),
        Asking::Ready(..) | Asking::Open(_) => {}
    }
    if guard.interrupted() {
        return Ok(Exit::Interrupted);
    }
    let (to, n, made) = post_question(ctx, sender, ticket.map(str::to_string).into_iter().collect(), text)?;
    let reached = watch_over(ctx, &to.task).and_then(|()| wake_or_reason(ctx, to.id));
    let sent = |note: &str| {
        ctx.out.line(&format!("보냄: 메시지 {n} → {}{note}", to.name));
        ctx.out.line("답은 메시지로 온다. 기다리지 않고 일한다. 더 물을 것은 답이 오기 전에 보낸다");
        Ok(Exit::Success)
    };
    // 지켜보는 프로세스가 바로 끝냈으면 그 까닭이나 답이 이미 메시지로 와 있다.
    let Some(row) = records_of(ctx)?.by_id(to.id).cloned() else { return sent("") };
    // 그 사이에 더 온 물음이 있으면 행을 지우지 않는다. 그 물음을 보낸 쪽이 이어서 깨운다.
    let only = made && row.mail_to == n;
    let failed = match reached {
        Ok(Ok(reached)) => return sent(reach_note(reached)),
        Ok(Err(Unreached::Interrupted)) => {
            ctx.out.line(&format!("저장: 메시지 {n} → {}", to.name));
            return Ok(Exit::Interrupted);
        }
        Ok(Err(Unreached::Reason(reason))) if only => refused(format!("{reason}. 기록으로 이어 간다")),
        Ok(Err(Unreached::Reason(reason))) => {
            ctx.out.line(&format!("저장: 메시지 {n} → {}", to.name));
            return Err(stop(reason));
        }
        Err(error) => error,
    };
    if only {
        if let Err(error) = end_session(ctx, &row, None, true) {
            ctx.out.err_line(&format!("이어 열려던 앞 대화를 정리하지 못했다. 정리한다: `pm session end {} --force`. {}", to.name, problem_text(&error)));
        }
    }
    Err(failed)
}

fn cmd_inbox(ctx: &Ctx, wait: bool) -> Result<Exit, PmError> {
    let row = registered(ctx)?;
    if !wait {
        return show_unread(ctx, &row, "새 메시지 없음");
    }
    if receives_by_itself(ctx, &row)? {
        return Err(stop("이 창에는 메시지가 저절로 들어온다. 들어오지 않으면 `pm session` 을 한 번 실행한다. 기다리지 말고 턴을 끝낸다"));
    }
    let guard = interrupt_guard()?;
    let harness = HarnessWatch::new();
    match wait_for_mail(&ctx.home, row.id, &row.session, WaitFor::Read, &WaitTiming::standard(), &|| harness.gone(), &|| guard.interrupted())? {
        // 기다리는 동안 일이 맡겨졌을 수 있다. 행을 다시 읽는다.
        WaitEnd::Mail(_) | WaitEnd::TimedOut => show_unread(ctx, &registered(ctx)?, "새 메시지 없음"),
        WaitEnd::Replaced | WaitEnd::Gone => {
            ctx.out.line("다른 기다림이 이어받았다");
            Ok(Exit::Success)
        }
        WaitEnd::Interrupted => Ok(Exit::Interrupted),
    }
}

/// 안 읽은 메시지를 상한까지 내고 낸 것까지 읽었다고 적는다.
pub(crate) fn show_unread(ctx: &Ctx, row: &SessionRow, none: &str) -> Result<Exit, PmError> {
    let unread = mails_after(&ctx.home, row.id, row.read_to)?;
    if unread.is_empty() {
        ctx.out.line(none);
        return Ok(Exit::Success);
    }
    let mut content = Content::new(ctx, row);
    let records = records_of(ctx)?;
    let mut read = None;
    for (index, mail) in unread.iter().enumerate() {
        // 첫 통은 길어도 낸다. 넘으면 아무것도 읽을 수 없는 세션이 된다. 기다리는 리뷰의 글은 싣지 않는다.
        if assigned_later(row, mail).is_none() && !content.take(&mail.text) && index > 0 {
            ctx.out.line("");
            ctx.out.line(&format!("남은 메시지 {}통. 다시 `pm session inbox`", unread.len() - index));
            break;
        }
        if index > 0 {
            ctx.out.line("");
        }
        show_mail(ctx, &records, row, mail, &mut content)?;
        read = Some(mail.n);
    }
    if let Some(read) = read {
        mark_read(&ctx.home, row.id, read)?;
    }
    Ok(Exit::Success)
}

/// 이 편지로 맡은 것이 아직 기다리는 리뷰면 그 일.
fn assigned_later<'r>(row: &'r SessionRow, mail: &Mail) -> Option<&'r Work> {
    row.now_and_waiting().1.iter().find(|work| work.message == mail.n)
}

/// 편지 한 통의 머리와 글, 그 편지로 맡은 일의 범위와 파일. 기다리는 리뷰나 끝난 리뷰를 맡긴 편지면 머리와 한 줄이다.
pub(crate) fn show_mail(ctx: &Ctx, records: &Records, row: &SessionRow, mail: &Mail, content: &mut Content) -> Result<(), PmError> {
    content.line(ctx, &mail_head(mail, &row.task));
    if let Some(work) = assigned_later(row, mail) {
        content.line(ctx, &format!("  {} 리뷰는 차례를 기다린다. 지금 리뷰를 내면 그 출력에 이어서 나온다", work.target()));
        return Ok(());
    }
    let works: Vec<Work> = row.work.iter().filter(|work| work.message == mail.n).cloned().collect();
    if row.project_wide() && mail.kind == MailKind::Assign && works.is_empty() {
        content.line(ctx, "  이미 냈거나 거둔 리뷰다. 더 할 일은 없다");
        return Ok(());
    }
    ctx.out.line(&mail.text);
    for line in work_lines(ctx, records, row, &works)? {
        content.line(ctx, &line);
    }
    for path in work_files(ctx, records, row, &works)? {
        content.file(&path, &shown(ctx, &path))?.iter().for_each(|line| ctx.out.line(line));
    }
    Ok(())
}

fn cmd_remove(ctx: &Ctx, paths: &[String]) -> Result<Exit, PmError> {
    let row = registered(ctx)?;
    let files: Vec<PathBuf> = paths.iter().map(|path| ctx.cwd.join(path)).collect();
    if let Err(problems) = remove_files(ctx, &row, &files)? {
        stop_if_any(&problems)?;
    }
    for path in paths {
        ctx.out.line(&format!("지움: {path}"));
    }
    Ok(Exit::Success)
}

// ── end, watch ───────────────────────────────────────────────────────────

/// 프로젝트의 세션이면 PM 은 자기 task 가 맡긴 리뷰만 거둔다. 다른 task 의 리뷰가 남으면 세션도 남는다. 모두 거두고 끝내는 것은 task 를 적지 않은 사용자의
/// 터미널이다.
fn cmd_end(ctx: &Ctx, name: &str, task: Option<&str>, force: bool) -> Result<Exit, PmError> {
    let task = match task {
        Some(task) => Some(task.to_string()),
        None => caller(&ctx.home, ctx.env)?.map(|row| row.task),
    };
    let task = match task {
        None if project_wide_name(name) && sessions_in_env(ctx.env)?.is_empty() => None,
        None => return Err(stop(format!("이 터미널은 등록한 세션이 아니다. task 를 적는다: `pm session end {name} --task <task>`"))),
        task => task,
    };
    let task = task.as_deref();
    let withdrawn = withdraw_waiting(ctx, task, name, force)?;
    let records = records_of(ctx)?;
    let place = task.unwrap_or("이 프로젝트");
    let Some(row) = records.named(task.unwrap_or_default(), name) else {
        if !withdrawn.is_empty() {
            ctx.out.line(&withdrawn_text(&withdrawn));
            return Ok(Exit::Success);
        }
        let names: Vec<&str> = records.sessions_of(task.unwrap_or_default()).filter(|row| !row.is_pm()).map(|row| row.name.as_str()).collect();
        return Err(stop(format!("{place} 에 {name} 세션이 없다. 있는 세션: {}", if names.is_empty() { "없음".into() } else { names.join(", ") })));
    };
    if row.is_pm() {
        return Err(stop("PM 세션은 이 명령으로 끝내지 않는다. 차수를 닫으려면 `pm handoff` 를 쓴다"));
    }
    if let Some(task) = task.filter(|task| !reviews_by(&records, row, task).others.is_empty()) {
        return withdraw_own(ctx, row, task, force, &withdrawn);
    }
    let ended = end_session(ctx, row, task, force).inspect_err(|_| {
        if !withdrawn.is_empty() {
            ctx.out.line(&withdrawn_text(&withdrawn));
        }
    })?;
    let window = if row.opened_by == OpenedBy::User { ". 창은 그대로다" } else { "" };
    ctx.out.line(&format!("끝냄: {name} (등록 번호 {}){window}", row.id));
    if !withdrawn.is_empty() {
        ctx.out.line(&withdrawn_text(&withdrawn));
    }
    if !ended.dropped.is_empty() {
        ctx.out.line(&format!("취소한 일: {}. 라운드와 고치던 변경은 남아 있다", ended.dropped));
    }
    if let Some(reason) = ended.left {
        let by_hand = open_command(ctx, row, true).map(|command| format!(". 아직 돌고 있으면 {} 로 열어 끝낸다", quoted_command(&command))).unwrap_or_default();
        ctx.out.line(&format!("끄지 못함: {reason}{by_hand}"));
    }
    Ok(Exit::Success)
}

fn withdrawn_text(clusters: &[String]) -> String {
    format!("거둠: {} 의 리뷰를 맡기지 않는다. 도는 전체 시험은 멈춘다", clusters.join(", "))
}

/// 이 이름의 세션에 맡기려고 전체 시험을 기다리던 리뷰를 거두고 그 묶음들을 돌려준다. `task` 가 None 이면 모든 task 의 것이다. `force` 가 아니면 거절이다.
/// 이 명령을 부르지 않은 PM 에게는 편지로 알린다.
fn withdraw_waiting(ctx: &Ctx, task: Option<&str>, name: &str, force: bool) -> Result<Vec<String>, PmError> {
    let of = |lease: &Lease| lease.waiting.iter().find(|waiting| task.is_none_or(|task| lease.session == task) && waiting.name == name).map(|waiting| waiting.cluster.clone());
    let records = records_of(ctx)?;
    let clusters: Vec<String> = records.leases.iter().filter_map(of).collect();
    if clusters.is_empty() {
        return Ok(clusters);
    }
    if !force {
        let row = records.named(task.unwrap_or_default(), name);
        if let Some((task, row)) = task.zip(row).filter(|(task, row)| !reviews_by(&records, row, task).others.is_empty()) {
            return Err(refuse_own(&records, row, task));
        }
        let open: String = row.map(|row| row.work.iter().map(|work| format!("{}, ", work.target())).collect()).unwrap_or_default();
        return Err(stop(format!("{name} 에 열린 일이 있다 ({open}{} 의 리뷰 앞의 전체 시험). 그래도 끝내려면 `pm session end {name} --force`. 고치던 변경은 슬롯에 남는다", clusters.join(", "))));
    }
    let asked_by = caller(&ctx.home, ctx.env)?.map(|row| row.id);
    edit_records(&ctx.home, |records| {
        let mut dropped = Vec::new();
        for at in 0..records.leases.len() {
            let Some(cluster) = of(&records.leases[at]) else { continue };
            records.leases[at].waiting.retain(|waiting| waiting.name != name);
            let pm = records.named(&records.leases[at].session, PM_NAME).map(|pm| pm.id);
            if let Some(pm) = pm.filter(|pm| asked_by != Some(*pm)) {
                let text = format!("{cluster} 의 리뷰를 거뒀다. 도는 전체 시험은 멈춘다");
                post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Drop, from: None, to: pm, tickets: Vec::new(), rounds: Vec::new(), text })?;
            }
            dropped.push(cluster);
        }
        Ok(dropped)
    })
}

/// 프로젝트의 세션에 맡긴 리뷰를 이 task 의 것과 다른 task 의 것으로 나눈 것. 전체 시험을 기다리는 것도 든다.
#[derive(Default)]
struct Reviews {
    /// 이 task 의 대상들. 슬롯을 돌려주어 맡긴 task 를 모르는 것도 든다.
    own: Vec<String>,
    /// 다른 task 의 대상과 그 task(`C-rate (billing)`).
    others: Vec<String>,
}

/// task 의 세션이면 비어 있다.
fn reviews_by(records: &Records, row: &SessionRow, task: &str) -> Reviews {
    let mut found = Reviews::default();
    if !row.project_wide() {
        return found;
    }
    let open = row.work.iter().map(|work| (work.target(), records.work_task(row, work)));
    let waiting = records.leases.iter().flat_map(|lease| lease.waiting.iter().filter(|waiting| waiting.name == row.name).map(|waiting| (waiting.cluster.as_str(), Some(lease.session.as_str()))));
    for (target, by) in open.chain(waiting) {
        let (list, shown) = match by.filter(|by| *by != task) {
            Some(by) => (&mut found.others, format!("{target} ({by})")),
            None => (&mut found.own, target.to_string()),
        };
        if !list.contains(&shown) {
            list.push(shown);
        }
    }
    found
}

/// 다른 task 의 리뷰가 있는 세션을 끝내거나 거둘 수 없는 까닭.
fn refuse_own(records: &Records, row: &SessionRow, task: &str) -> PmError {
    let (name, reviews) = (&row.name, reviews_by(records, row, task));
    let others = reviews.others.join(", ");
    stop(if reviews.own.is_empty() {
        format!("{name} 에 이 task 가 맡긴 리뷰가 없고 다른 task 의 리뷰가 있다: {others}. 그 리뷰를 낸 뒤에 끝낸다. 지금 끝내려면 사용자가 터미널에서 `pm session end {name} --force` 를 실행한다")
    } else {
        format!("{name} 에 이 task 가 맡긴 리뷰가 열려 있다 ({}). 거두려면 `pm session end {name} --force`. 다른 task 의 리뷰가 있어 세션은 남는다: {others}", reviews.own.join(", "))
    })
}

/// 다른 task 의 리뷰가 있는 프로젝트의 세션에서 이 task 의 리뷰만 거두고 그 세션에 알린다. `waited` 는 방금 거둔, 전체 시험을 기다리던 리뷰의 묶음들이다.
fn withdraw_own(ctx: &Ctx, row: &SessionRow, task: &str, force: bool, waited: &[String]) -> Result<Exit, PmError> {
    if !force {
        return Err(refuse_own(&records_of(ctx)?, row, task));
    }
    // 실패한 대화를 깨우면 같은 실패가 되풀이된다. 남은 리뷰의 PM 은 그 실패를 이미 안다.
    let failed = matches!(harness_for(ctx, &row.harness).and_then(|harness| harness.state(row)), Ok(SessionState::Failed(_)));
    let asked_by = caller(&ctx.home, ctx.env)?.map_or(0, |row| row.id);
    let mut passed = Vec::new();
    let (own, left, told) = edit_records(&ctx.home, |records| {
        // 앞에서 본 뒤에 리뷰를 냈거나 다른 PM 이 더 맡겼을 수 있다.
        let now = records.by_id(row.id).cloned().ok_or_else(|| stop(format!("그 사이에 {} 를 끝냈다", row.name)))?;
        let (dropped, kept): (Vec<Work>, Vec<Work>) = now.work.iter().cloned().partition(|work| records.work_task(&now, work).is_none_or(|by| by == task));
        if dropped.is_empty() {
            return if waited.is_empty() { Err(refuse_own(records, &now, task)) } else { Ok((Vec::new(), reviews_by(records, &now, task).others, false)) };
        }
        let mut own: Vec<String> = dropped.iter().map(|work| work.target().to_string()).collect();
        own.dedup();
        let current = kept.first().is_some_and(|next| next.message != now.work[0].message);
        let before = copy_users(records);
        records.by_id_mut(row.id).expect("방금 찾은 행").work = kept;
        passed = passed_copies(records, &before);
        let edited = records.by_id_mut(row.id).expect("방금 찾은 행");
        if current && !failed {
            // 되묻기와 쉰다는 알림은 거둔 리뷰의 것이다. 다음 리뷰는 처음부터 본다.
            edited.work.iter_mut().filter(|work| work.notice.as_deref().is_some_and(notice_cleared_by_mail)).for_each(|work| work.notice = None);
        }
        let tickets: Vec<String> = dropped.iter().filter_map(|work| work.ticket.clone()).collect();
        let next = if current { format!(". 지금 할 리뷰는 `{}` 가 보인다", join_command(&row.name, "")) } else { String::new() };
        let text = format!("{} 의 리뷰를 거뒀다. 더 보지 않는다{next}", own.join(", "));
        let letter = NewMail { kind: MailKind::Drop, from: None, to: row.id, tickets: tickets.clone(), rounds: Vec::new(), text };
        if failed {
            post_known(ctx, records, row.id, letter)?;
        } else {
            post(&ctx.home, ctx.clock, records, letter)?;
        }
        if let Some(pm) = records.named(task, PM_NAME).map(|pm| pm.id) {
            let text = format!("{} 에 맡긴 리뷰를 거뒀다: {}. 라운드는 남아 있다", row.name, own.join(", "));
            post_known(ctx, records, asked_by, NewMail { kind: MailKind::Drop, from: None, to: pm, tickets, rounds: Vec::new(), text })?;
        }
        let now = records.by_id(row.id).cloned().expect("방금 고친 행");
        Ok((own, reviews_by(records, &now, task).others, !failed))
    })?;
    renew_copies(ctx, &passed, &|| false);
    if !own.is_empty() {
        ctx.out.line(&format!("거둠: {} 의 리뷰. 라운드는 남아 있다", own.join(", ")));
    }
    if !waited.is_empty() {
        ctx.out.line(&withdrawn_text(waited));
    }
    ctx.out.line(&if left.is_empty() {
        format!("세션은 그대로다. 남은 리뷰는 없다. 끝내려면 `pm session end {}`", row.name)
    } else {
        format!("세션은 그대로다. 남은 리뷰: {}. 이 대화를 더 쓸 수 없으면 다시 맡길 때 `--new` 를 붙인다. 남은 리뷰도 새 대화가 이어받는다", left.join(", "))
    });
    if told {
        watch_over(ctx, "")?;
        match wake_or_reason(ctx, row.id)? {
            Ok(_) => {}
            Err(Unreached::Interrupted) => return Ok(Exit::Interrupted),
            Err(Unreached::Reason(reason)) => ctx.out.line(&format!("깨우지 못함: {reason}")),
        }
    }
    Ok(Exit::Success)
}

/// 끝낸 세션이 하던 일과, 하네스에서 끄지 못한 까닭.
struct Ended {
    dropped: String,
    left: Option<String>,
}

/// 세션을 하네스에서 끄고 등록, 표시, 그 세션의 상태 파일을 지운다. 턴의 기록(`.log`)은 남긴다. `task` 를 주면 그 사이에 다른 task 의 리뷰가 더해진 프로젝트의
/// 세션은 지우지 않는다.
fn end_session(ctx: &Ctx, row: &SessionRow, task: Option<&str>, force: bool) -> Result<Ended, PmError> {
    let name = &row.name;
    let open = |row: &SessionRow| row.work.iter().map(|work| work.target().to_string()).collect::<Vec<_>>().join(", ");
    let refuse_open = |row: &SessionRow| stop(format!("{name} 에 열린 일이 있다 ({}). 그래도 끝내려면 `pm session end {name} --force`. 고치던 변경은 슬롯에 남는다", open(row)));
    if !row.work.is_empty() && !force {
        return Err(refuse_open(row));
    }
    let left = stop_harness(ctx, row)?;
    if let Some(reason) = left.as_ref().filter(|_| !force) {
        return Err(stop(format!("{name} 를 끄지 못해 등록을 지우지 않았다. {reason}. 등록만 지우려면 `pm session end {name} --force`")));
    }
    let asked_by = caller(&ctx.home, ctx.env)?.map_or(0, |row| row.id);
    let mut passed = Vec::new();
    let dropped = edit_records(&ctx.home, |records| {
        let Some(now) = records.by_id(row.id).cloned() else { return Ok(String::new()) };
        let others = task.map(|task| reviews_by(records, &now, task).others).unwrap_or_default();
        if !others.is_empty() {
            return Err(stop(format!("그 사이에 {name} 에 다른 task 의 리뷰가 더해져 등록을 지우지 않았다: {}. 이 task 의 리뷰를 거두려면 같은 명령을 다시 부른다", others.join(", "))));
        }
        if !now.work.is_empty() && !force {
            return Err(refuse_open(&now));
        }
        let (told, before) = (records.by_pm(&now), copy_users(records));
        let waits = if now.is_previous() && !settled(&ctx.home, records, &now)? { asker_of(&ctx.home, records, &now)?.cloned() } else { None };
        drop_row(records, row.id);
        if let Some(asker) = waits.filter(|asker| asker.id != asked_by) {
            post(&ctx.home, ctx.clock, records, asker_notice(&asker, unanswered(&now, "물음을 거뒀다")))?;
        }
        passed = passed_copies(records, &before);
        for (pm, own) in told.into_iter().filter(|(_, own)| !own.work.is_empty()) {
            let text = format!("{name} 를 끝내며 맡은 일을 취소했다: {}. 라운드와 고치던 변경은 남아 있다", open(&own));
            let tickets = own.work.iter().filter_map(|work| work.ticket.clone()).collect();
            post_known(ctx, records, asked_by, NewMail { kind: MailKind::Drop, from: None, to: pm, tickets, rounds: Vec::new(), text })?;
        }
        Ok(open(&now))
    })?;
    remove_session_files(&ctx.home, row)?;
    renew_copies(ctx, &passed, &|| false);
    Ok(Ended { dropped, left })
}

/// 종결한 묶음의 티켓을 맡았던 나눈 세션을 끝낸다. 열린 일이 있는 세션은 그대로 둔다. 종결은 이미 끝났으므로 실패는 줄로만 알린다.
pub(crate) fn end_forks(ctx: &Ctx, tickets: &[String]) {
    let forks = match forks_of(ctx, tickets) {
        Ok(forks) => forks,
        Err(error) => return ctx.out.err_line(&format!("끝낼 나눈 세션을 찾지 못했다: {}", problem_text(&error))),
    };
    for row in forks {
        match end_session(ctx, &row, None, false) {
            Ok(_) => ctx.out.line(&format!("나눈 세션을 끝냄: {}", row.name)),
            Err(error) => ctx.out.err_line(&format!("나눈 세션을 끝내지 못했다: {} ({})", row.name, problem_text(&error))),
        }
    }
}

fn forks_of(ctx: &Ctx, tickets: &[String]) -> Result<Vec<SessionRow>, PmError> {
    let mut found = Vec::new();
    for row in records_of(ctx)?.sessions.into_iter().filter(|row| row.forked_from.is_some() && row.work.is_empty()) {
        let mails = mails_after(&ctx.home, row.id, 0)?;
        if mails.iter().any(|mail| mail.kind == MailKind::Assign && mail.tickets.iter().any(|ticket| tickets.contains(ticket))) {
            found.push(row);
        }
    }
    Ok(found)
}

/// `pm` 이 띄운 세션을 하네스에서 끈다. 끄지 못했거나 아직 도는지 모르면 그 까닭이다.
fn stop_harness(ctx: &Ctx, row: &SessionRow) -> Result<Option<String>, PmError> {
    if row.opened_by == OpenedBy::User {
        return Ok(None);
    }
    let stopped = harness_for(ctx, &row.harness).and_then(|harness| match harness.state(row)? {
        SessionState::Closed => Ok(None),
        SessionState::Unknown(reason) => Ok(Some(reason)),
        _ => harness.stop(row).map(|()| None),
    });
    match stopped {
        Ok(left) => Ok(left),
        Err(SessionError::Engine(error)) => Err(error.into()),
        Err(error) => Ok(Some(error.to_string())),
    }
}

fn cmd_watch(ctx: &Ctx, id: u64) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let records = records_of(ctx)?;
    let Some(row) = records.by_id(id) else { return Ok(Exit::Success) };
    if let Some(exit) = deliver_mails(ctx, row, &|name| harness_for(ctx, name), &|| guard.interrupted())? {
        return Ok(exit);
    }
    // 지켜보는 프로세스는 `watch_env` 로 떠 이 변수들이 없다. 있으면 뜨는 사이에 이름을 잃은 배달 프로세스다. 앞 창의 접속 열쇠를 쥔 채 남지 않는다.
    if ctx.env.iter().any(|(name, _)| is_tool_env(name)) {
        return Ok(Exit::Success);
    }
    let profile = harness_profile(&ctx.home, &row.harness, None)?;
    let timing = WatchTiming::standard(Duration::from_secs_f64(profile.idle_timeout));
    run_watch(ctx, id, &timing, &|name| harness_for(ctx, name), &|| guard.interrupted())
}

/// 이 라운드 글이 제출된 것인가.
pub(crate) fn is_submitted(text: &str) -> bool {
    !submit_records(text).is_empty()
}
