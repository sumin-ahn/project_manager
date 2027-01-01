//! `pm handoff` — 인계 글을 log 에 남기고 이 세션이 고친 문서와 함께 올린 뒤 task 를 닫는다(스킬 설계 3.5절).

use crate::cli::{flag, value};
use crate::log::{missing_log, read_log};
use crate::session_cmd::{interrupt_guard, labeled, not_shared, problem_text, refuse_in_sandbox, stop};
use crate::text_arg::read_text_arg;
use clap::{ArgMatches, Command};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::handoff_text::{handoff_entry, handoff_text_problem, last_handoff, list_or_none, tickets_after_handoff, HandoffFacts};
use pm_core::platform::Os;
use pm_core::regression_rules::short;
use pm_core::session_rules::{subject_particle, PM_NAME};
use pm_core::slot_git_rules::apply_git_snapshot;
use pm_core::task_rules::{todo_parts, validate_task_name};
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::finish_git::current_branch;
use pm_infra::git::{called_process_error, BOARD_GIT_TIMEOUT};
use pm_infra::guard::is_home_doc;
use pm_infra::handoff_claims::claimed_tickets_for_session;
use pm_infra::fs::exists;
use pm_infra::home_docs::{doc_problems, home_rel, marked_docs, untouched_decisions};
use pm_infra::log_store::{append_entry, next_task_session};
use pm_infra::paths::log_file;
use pm_infra::pool_store::{edit_records, slots_for_task_strict, Records};
use pm_infra::record_push::{changed_paths, push_record, Place, Planned};
use pm_infra::rename::{share_names, Slots};
use pm_infra::regression::{slot_check_error, slot_state};
use pm_infra::session_board::{open_work, records_of};
use pm_infra::session_commit::{slot_changes, split_changes, ChangeSplit};
use pm_infra::session_previous::{asking, Asking};
use pm_infra::slot_snapshot::snapshot_slot_git;
use pm_infra::task_store::{read_task_todos, task_archive_candidates};
use pm_infra::ticket_store::ticket_files;
use pm_infra::worktree_pool::{slot_worktree, SlotOpError};
use pm_pycompat::pyjson::JValue;
use std::path::Path;

/// 하위 명령 이름.
pub const HANDOFF_COMMAND: &str = "handoff";
/// 거절 글에 적는 파일의 수.
const FILES_SHOWN: usize = 20;
const DONE: &str = "done";
/// 등록 번호는 1 부터다. PM 행이 없는 task 의 자리에 쓴다.
const NO_ROW: u64 = 0;

/// `pm handoff` 인자.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffArgs {
    pub task: String,
    pub text: Option<String>,
    pub user_ack: Option<String>,
    pub force_handoff: bool,
    pub dry_run: bool,
}

pub fn handoff_command() -> Command {
    Command::new(HANDOFF_COMMAND)
        .about("인계 글과 이 세션이 고친 문서를 올리고 task 를 닫는다.")
        .arg(value("text").value_name("글").allow_hyphen_values(true).help("다음에 할 일, 사용자가 정할 것, 티켓에 없는 배운 점. `-` 면 표준 입력에서 읽는다"))
        .arg(value("task").long("task").value_name("이름").required(true).help("닫을 task"))
        .arg(value("user_ack").long("user-ack").value_name("task").help("사용자가 끝내자고 했다. 값은 task 이름이다"))
        .arg(flag("force_handoff", "force-handoff").help("누가 고쳤는지 모르는 슬롯의 변경을 그대로 두고 끝낸다"))
        .arg(flag("dry_run", "dry-run").help("쓰지 않고 만들 항목과 올릴 문서를 보인다"))
}

pub fn parse_handoff(matches: &ArgMatches) -> HandoffArgs {
    let text = |id: &str| matches.get_one::<String>(id).cloned();
    HandoffArgs {
        task: text("task").expect("필수 인자"),
        text: text("text"),
        user_ack: text("user_ack"),
        force_handoff: matches.get_flag("force_handoff"),
        dry_run: matches.get_flag("dry_run"),
    }
}

/// 빌린 슬롯 하나에서 읽은 것.
struct Slot {
    name: String,
    /// log 에 적을 `<브랜치> <커밋>, <시험 상태>`.
    state: String,
    git: Option<JValue>,
    split: ChangeSplit,
}

/// 올리기 앞에 읽은 것 전부.
struct Found {
    records: Records,
    /// 이 task 의 `pm` 행의 등록 번호.
    pm: Option<u64>,
    slots: Vec<Slot>,
    /// 이 세션이 고친 PM 홈 문서.
    docs: Vec<String>,
    /// 이 세션이 발행하고 고치지 않은 결정 기록. 올릴 것은 없고 빈 절만 본다.
    untouched: Vec<String>,
    /// 나머지 바뀐 PM 홈 문서.
    other_docs: Vec<String>,
}

pub fn run_handoff_cmd(ctx: &Ctx, args: &HandoffArgs) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    let task = args.task.as_str();
    let mut _names = None;
    if !args.dry_run {
        let mut slots = Slots::from([None]);
        slots.extend(records_of(ctx)?.leases.iter().filter(|lease| lease.session == task).map(|lease| Some(lease.slot.clone())));
        let Some(held) = share_names(ctx, &slots, &|| guard.interrupted())? else { return Ok(cut_off(ctx, "바뀐 것은 없다.")) };
        _names = Some(held);
    }
    let records = records_of(ctx)?;
    if !records.tasks.iter().any(|row| row.name == task) {
        return Err(stop(missing_task(ctx, &records, task)?));
    }
    let text = args.text.as_deref().map(read_text_arg).transpose()?.map(|text| text.replace("\r\n", "\n").trim_matches('\n').to_string());
    let found = read_state(ctx, records, task)?;
    let text_problem = handoff_text_problem(text.as_deref());
    let problems = problems(ctx, args, &found, text_problem.as_deref())?;
    if let Some(refusal) = refusal(&problems, args, text_problem.is_some()) {
        return Err(refusal);
    }
    let text = text.expect("글이 없으면 앞에서 멈췄다");
    let date = today_local(ctx.clock)?;
    let todos = read_task_todos(&ctx.home, task)?.iter().map(todo_text).collect::<Vec<_>>();
    let facts = HandoffFacts {
        finished: Vec::new(),
        open: claimed_tickets_for_session(&ctx.home, task)?,
        slots: found.slots.iter().map(|slot| format!("{}: {}", slot.name, slot.state)).collect(),
        todos,
        left: found.slots.iter().filter(|slot| !slot.split.unmarked.is_empty()).map(|slot| format!("{} 의 {}", slot.name, slot.split.unmarked.join(", "))).collect(),
    };
    if args.dry_run {
        let log = read_log(ctx, &log_file(&ctx.home))?;
        let entry = planned_entry(ctx, task, &log, &text, &date, &facts)?;
        ctx.out.line("[미리보기] 아무것도 쓰지 않았다. log 에 더할 항목:");
        ctx.out.line(entry.text.as_deref().map_or("(같은 인계가 이미 있어 더하지 않는다)", |text| text.trim_matches('\n')));
        ctx.out.line(&format!("올릴 문서: {}", list_or_none(&shown_docs(ctx, &found.docs)?, ", ")));
        return Ok(Exit::Success);
    }
    refuse_in_sandbox(ctx)?;
    if guard.interrupted() {
        return Ok(cut_off(ctx, "바뀐 것은 없다."));
    }
    let log = log_file(&ctx.home);
    let recorded = push_record(ctx, Place::Home, &mut |edits| {
        let current = edits.read_text(&log)?.ok_or_else(|| missing_log(ctx, &log))?;
        let entry = planned_entry(ctx, task, &current, &text, &date, &facts)?;
        for doc in &found.docs {
            edits.include(&ctx.home.root.join(doc))?;
        }
        if let Some(text) = &entry.text {
            append_entry(edits, &log, text)?;
        }
        edits.mark_conflicts();
        // 받은 글로 바뀌었을 수 있어 다시 본다.
        crate::session_cmd::stop_if_any(&doc_problems(ctx, &found.docs)?)?;
        Ok(Planned::Go { message: format!("handoff {task} {}차", entry.number), done: entry })
    });
    let recorded = match recorded {
        Ok(recorded) => recorded.unwrap_or_else(|_| unreachable!("멈추지 않는 plan 이다")),
        Err(error) => match not_shared(error, &format!("인계하지 않았다. task {task} 는 열려 있고 고친 문서는 그대로다")) {
            PmError::Reject(text) if guard.interrupted() => {
                ctx.out.err_line(&text);
                return Ok(Exit::Interrupted);
            }
            error => return Err(error),
        },
    };
    if guard.interrupted() {
        let place = if recorded.pushed { "올라가 있고" } else { "커밋돼 있고" };
        return Ok(cut_off(ctx, &format!("인계 {}차는 {place} task {task} 는 열려 있다. 같은 명령을 다시 부르면 항목을 더하지 않고 닫는다: `{} '<같은 글>'`", recorded.done.number, command(task))));
    }
    close(ctx, task, &found, recorded.done.number)?;
    let exit = say(ctx, task, &found, &recorded, facts.todos.len(), &facts.open)?;
    // 등록한 창이 인계했을 때만이다. 인계는 끝났으므로 판정하지 못해도 실패가 아니다.
    let records = records_of(ctx)?;
    let left = found.pm.filter(|pm| found.records.by_id(*pm).is_some_and(|row| !row.session.is_empty())).and_then(|pm| records.by_id(pm));
    match left.map(|row| asking(ctx, &records, row)) {
        Some(Ok(Asking::Ready(..))) => ctx.out.line("이 창은 닫아도 된다. 다음 세션이 물으면 이 대화를 이어 연다"),
        Some(Err(error)) => ctx.out.err_line(&format!("다음 세션이 이 대화에 물을 수 있는지 모른다: {}", problem_text(&error))),
        _ => {}
    }
    Ok(exit)
}

/// Ctrl+C 로 끊긴 자리와 남은 것을 말한다.
fn cut_off(ctx: &Ctx, left: &str) -> Exit {
    ctx.out.err_line(&format!("[중단] Ctrl+C. {left}"));
    Exit::Interrupted
}

/// 올릴 문서의 이름. 작업 폴더에 없는 것은 지워 올리는 것이다.
fn shown_docs(ctx: &Ctx, docs: &[String]) -> Result<Vec<String>, EngineError> {
    docs.iter().map(|doc| Ok(if exists(&ctx.home.root.join(doc))? { doc.clone() } else { format!("{doc} (지움)") })).collect()
}

fn say(ctx: &Ctx, task: &str, found: &Found, recorded: &pm_infra::record_push::Recorded<Entry>, todos: usize, open: &[String]) -> Result<Exit, PmError> {
    let entry = &recorded.done;
    let done = match (&entry.text, recorded.pushed, &recorded.commit) {
        (Some(_), true, _) => ", log 를 올림",
        (None, true, Some(_)) if !found.docs.is_empty() => ", 문서를 올림",
        (None, true, _) => ", 이미 올라가 있음",
        (None, false, _) => ", 이미 적혀 있음",
        (Some(_), false, _) => "",
    };
    ctx.out.line(&format!("인계 기록: {}차 (task {task}){done}{}", entry.number, recorded.note));
    ctx.out.line(&labeled("이 세션의 일", &format!("끝난 티켓 {}. 열린 티켓 {}", list_or_none(&entry.finished, ", "), list_or_none(open, ", "))));
    ctx.out.line(&labeled("열린 할 일", &format!("{todos}건")));
    let line = |label: &str, items: Vec<String>| {
        if !items.is_empty() {
            ctx.out.line(&labeled(label, &items.join(", ")));
        }
    };
    let at = |slot: &Option<String>| slot.as_deref().map(|slot| format!(" ({slot})")).unwrap_or_default();
    let mut others: Vec<String> = open_work(&found.records, task)
        .filter(|(row, _)| !row.is_pm())
        .map(|(row, work)| format!("{} {} {} 일하는 중{}", work.target(), row.name, subject_particle(&row.name), at(&work.slot)))
        .collect();
    others.extend(found.records.leases.iter().filter(|lease| lease.session == task).filter_map(|lease| {
        lease.waiting.first().map(|waiting| format!("{} 리뷰가 전체 시험을 기다리는 중 ({})", waiting.cluster, lease.slot))
    }));
    line("다른 세션의 일", others);
    line("함께 올린 문서", shown_docs(ctx, &found.docs)?);
    line("남긴 문서", found.other_docs.iter().map(|doc| format!("{doc} ({})", doc_holder(&found.records, task, doc))).collect());
    let mut left = Vec::new();
    for slot in &found.slots {
        let mut files: Vec<String> = slot.split.mine.iter().map(|path| format!("{path} (이 세션이 고침)")).collect();
        files.extend(slot.split.others.iter().map(|(path, id)| format!("{path} ({})", editing(&found.records, task, *id))));
        files.extend(slot.split.unmarked.iter().map(|path| format!("{path} (표시 없음)")));
        if !files.is_empty() {
            left.push(format!("{}: {}", slot.name, files.join(", ")));
        }
    }
    line("남긴 변경", left);
    ctx.out.line(&format!("다음 세션의 첫 줄: `pm bootstrap --task {task}`"));
    Ok(Exit::Success)
}

/// 고치는 세션. 다른 task 의 세션이면 그 task 를 붙인다. 프로젝트의 세션이면 이름만이다.
fn editing(records: &Records, task: &str, id: u64) -> String {
    let Some(row) = records.by_id(id) else { return "끝난 세션이 고침".to_string() };
    let of = if row.task == task || row.project_wide() { String::new() } else { format!("{} 의 ", row.task) };
    format!("{of}{} {} 고치는 중", row.name, subject_particle(&row.name))
}

fn doc_holder(records: &Records, task: &str, doc: &str) -> String {
    match records.home_editing.iter().find(|(marked, _)| marked == doc) {
        Some((_, id)) => editing(records, task, *id),
        None => "표시 없음".to_string(),
    }
}

fn todo_text(todo: &JValue) -> String {
    let (id, text) = todo_parts(todo);
    format!("{id}. {text}")
}

/// 없는 task 의 까닭과 다음에 할 일.
fn missing_task(ctx: &Ctx, records: &Records, task: &str) -> Result<String, PmError> {
    if validate_task_name(task, &[], Os::CURRENT).is_ok() && !task_archive_candidates(&ctx.home, task)?.is_empty() {
        return Ok(format!("task {task} 는 끝나 보관했다. 되살린다: `pm config task reopen {task}`"));
    }
    let names: Vec<&str> = records.tasks.iter().map(|row| row.name.as_str()).collect();
    let there = if names.is_empty() { "있는 task 가 없다".to_string() } else { format!("있는 task: {}", names.join(", ")) };
    Ok(format!("task {task} 가 없다. {there}"))
}

fn read_state(ctx: &Ctx, records: Records, task: &str) -> Result<Found, PmError> {
    let pm = records.named(task, PM_NAME).map(|row| row.id);
    let mut slots = Vec::new();
    for lease in slots_for_task_strict(&ctx.home, task)? {
        let Some(tree) = slot_worktree(ctx, &lease.slot).map_err(slot_check_error)? else {
            slots.push(Slot { name: lease.slot, state: "폴더 없음".to_string(), git: None, split: ChangeSplit::default() });
            continue;
        };
        let changes = slot_changes(ctx.git, &tree)?;
        slots.push(Slot {
            state: format!("{}, {}", place_of(ctx, &tree)?, slot_state(ctx, &tree)?.text),
            git: snapshot_slot_git(ctx, &lease.slot).map_err(|error| slot_check_error(SlotOpError::from(error)))?,
            split: split_changes(&changes, &lease.editing, pm.unwrap_or(NO_ROW), false, &[], &[]).expect("경로를 주지 않았다"),
            name: lease.slot,
        });
    }
    let docs = pm.map_or_else(|| Ok(Vec::new()), |pm| marked_docs(ctx, &records, pm))?;
    let untouched = pm.map_or_else(|| Ok(Vec::new()), |pm| untouched_decisions(ctx, &records, pm, &docs))?;
    let changed = changed_paths(ctx, Place::Home, None)?;
    let changed = changed.iter().map(|path| home_rel(&ctx.home, path));
    let other_docs = changed.filter(|path| is_home_doc(&ctx.home, path) && !docs.contains(path)).collect();
    Ok(Found { records, pm, slots, docs, untouched, other_docs })
}

/// `<브랜치> <커밋 7자>`.
fn place_of(ctx: &Ctx, tree: &Path) -> Result<String, EngineError> {
    let args = ["rev-parse", "HEAD"];
    let head = ctx.git.run(tree, &args, &[], Some(BOARD_GIT_TIMEOUT))?;
    if head.code != 0 {
        return Err(called_process_error(tree, &args, &head));
    }
    let branch = current_branch(ctx.git, tree)?.unwrap_or_else(|| "브랜치 없음".to_string());
    Ok(format!("{branch} {}", short(head.stdout.trim())))
}

/// 인계하지 않는 까닭 전부.
fn problems(ctx: &Ctx, args: &HandoffArgs, found: &Found, text: Option<&str>) -> Result<Vec<String>, PmError> {
    let task = &args.task;
    let mut problems = Vec::new();
    if !args.dry_run && args.user_ack.as_ref() != Some(task) {
        problems.push(format!("사용자의 확인이 없다. 사용자가 끝내자고 했을 때만 `--user-ack {task}` 을 붙인다"));
    }
    problems.extend(text.map(str::to_string));
    for slot in found.slots.iter().filter(|slot| !args.force_handoff && !slot.split.unmarked.is_empty()) {
        let files = &slot.split.unmarked;
        let more = if files.len() > FILES_SHOWN { format!(" 외 {}개", files.len() - FILES_SHOWN) } else { String::new() };
        let shown = &files[..files.len().min(FILES_SHOWN)];
        let add: String = shown.iter().map(|path| format!(" --add {}", pm_core::shell_render::shlex_quote(path))).collect();
        problems.push(format!(
            "{} 에 누가 고쳤는지 모르는 변경이 있다: {}{more}. 커밋하려면 `pm session submit '<제목>'{add}`, 그대로 두고 끝내려면 사용자에게 묻고 `--force-handoff`",
            slot.name,
            shown.join(", ")
        ));
    }
    problems.extend(doc_problems(ctx, &found.docs)?);
    problems.extend(doc_problems(ctx, &found.untouched)?);
    Ok(problems)
}

/// 거절. 글이 까닭이면 적을 것과 그대로 칠 수 있는 예를, 아니면 다시 칠 명령을 붙인다.
fn refusal(problems: &[String], args: &HandoffArgs, no_text: bool) -> Option<PmError> {
    let PmError::Reject(text) = crate::session_cmd::stop_if_any(problems).err()? else { unreachable!("거절만 돌려준다") };
    let next = if no_text { text_guide(&args.task, Os::CURRENT) } else { format!("고친 뒤 다시 부른다: `{}{} '<같은 글>'`", command(&args.task), if args.force_handoff { " --force-handoff" } else { "" }) };
    Some(PmError::Reject(format!("{text}\n{next}")))
}

fn command(task: &str) -> String {
    format!("pm handoff --task {task} --user-ack {task}")
}

const EXAMPLE: &str = "다음: T-0018 을 맡긴다. 사용자가 정할 것: 쿠폰의 만료 기준.";

fn text_guide(task: &str, os: Os) -> String {
    let command = command(task);
    let mut guide = format!(
        "적을 것        다음에 할 일, 사용자가 정할 것, 티켓과 라운드에 없는 배운 점, 시험이 실패한 사정\n적지 않을 것   티켓 목록, 커밋, 시험 결과. 엔진이 적는다\n예:\n{command} - <<'EOF'\n{EXAMPLE}\nEOF"
    );
    if os == Os::Windows {
        guide.push_str(&format!("\n예 (PowerShell):\n{command} @'\n{EXAMPLE}\n'@"));
    }
    guide
}

/// log 에 더할 항목. `text` 가 None 이면 같은 인계가 이미 있다.
struct Entry {
    number: u64,
    finished: Vec<String>,
    text: Option<String>,
}

fn planned_entry(ctx: &Ctx, task: &str, log: &str, text: &str, date: &str, facts: &HandoffFacts) -> Result<Entry, PmError> {
    let names = records_of(ctx)?.task_names(task);
    let mut finished = Vec::new();
    for id in tickets_after_handoff(log, &names)? {
        if ticket_files(&ctx.home, &id)?.iter().any(|(status, _)| status == DONE) {
            finished.push(id);
        }
    }
    if let Some(last) = last_handoff(log, &names)?.filter(|last| last.text == text && finished.is_empty()) {
        return Ok(Entry { number: last.number, finished: last.finished, text: None });
    }
    let number = next_task_session(&ctx.home, &names, log)?;
    let entry = handoff_entry(task, number, date, text, &HandoffFacts { finished: finished.clone(), ..facts.clone() });
    Ok(Entry { number, finished, text: Some(entry) })
}

/// 슬롯의 git 상태를 적고, `pm` 행의 세션을 이 인계를 적은 앞 대화로 옮기고, 문서의 표시를 비운다.
fn close(ctx: &Ctx, task: &str, found: &Found, number: u64) -> Result<(), PmError> {
    edit_records(&ctx.home, |records| {
        for lease in records.leases.iter_mut().filter(|lease| lease.session == task) {
            if let Some(slot) = found.slots.iter().find(|slot| slot.name == lease.slot) {
                apply_git_snapshot(lease, slot.git.clone(), None);
            }
        }
        if let Some(id) = found.pm {
            if let Some(row) = records.by_id_mut(id) {
                row.leave(Some(number));
            }
            records.clear_home_marks(id);
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<HandoffArgs, clap::Error> {
        let argv = ["pm", HANDOFF_COMMAND].iter().chain(args).map(std::ffi::OsString::from);
        match crate::cli::parse(argv)?.command {
            crate::cli::PmCommand::Handoff(args) => Ok(args),
            _ => panic!("handoff 가 아니다"),
        }
    }

    /// task 는 반드시 준다. 없앤 옵션은 해석하지 않는다. 글은 `-` 로 시작해도 된다.
    #[test]
    fn task_is_required_and_old_options_are_gone() {
        for args in [&[][..], &["글"], &["--task", "t", "--ack-dirty", "x"], &["--task", "t", "--auto-trigger", "글"]] {
            assert_eq!(parsed(args).unwrap_err().exit_code(), 2, "{args:?}");
        }
        let args = parsed(&["--task", "t", "--user-ack", "t", "-"]).unwrap();
        assert_eq!(args, HandoffArgs { task: "t".into(), text: Some("-".into()), user_ack: Some("t".into()), force_handoff: false, dry_run: false });
    }

    /// 예의 줄은 들여 쓰지 않는다. 들여 쓴 here-doc 은 끝나지 않는다.
    #[test]
    fn examples_can_be_pasted_as_they_are() {
        let guide = text_guide("main", Os::Other);
        assert!(guide.ends_with(&format!("\n예:\npm handoff --task main --user-ack main - <<'EOF'\n{EXAMPLE}\nEOF")), "{guide}");
        assert!(text_guide("main", Os::Windows).ends_with(&format!("\npm handoff --task main --user-ack main @'\n{EXAMPLE}\n'@")));
    }
}
