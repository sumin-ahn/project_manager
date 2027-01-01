//! `pm release` — 판 하나를 내는 여덟 단계, 태그나 보호 브랜치 하나를 올리기, 확인을 받고 명령 하나를 돌리기 (ADR-0117).
//!
//! `pm release <판>` 은 같은 줄을 되풀이해 부른다. 부를 때마다 git, 원격, 저장소의 릴리즈 명령, log 에게 이미 됐는지 물어 멈춘 곳부터 잇는다. 원격의 태그,
//! 공개, 보호 브랜치를 바꾸는 일은 사용자의 확인 뒤에만 한다. 확인은 사용자가 세션의 입력창에 적은 1회 허용 줄이나, 세션 번호가 없는 터미널의
//! `--user-ack` 뿐이다.

use crate::board_regression::changed_text;
use crate::cli::{flag, value, PmCommand};
use crate::hook_git::switched_on;
use crate::record::record;
use crate::session_cmd::{interrupt_guard, problem_text, refuse_in_sandbox};
use clap::{ArgMatches, Command};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::git_hook_rules::SKIP_LIVE_TEST;
use pm_core::log_entries::build_log_entry;
use pm_core::regression_rules::{short, Verdict};
use pm_core::release_flow_rules::{
    evidence_line, evidence_lines, evidence_stops, evidence_summary, go_line, push_line, run_line, version_problem, CiState, Confirmation, Evidence, LiveState, Stop,
};
use pm_core::session_rules::{RELEASE_COMMAND, USER_ACK_OPTION};
use pm_core::shell_render::shlex_join;
use pm_infra::areas_store::{repo_ci, repo_protected, repo_release};
use pm_infra::ci_watch::{ci_state, start_ci};
use pm_infra::clock::{now_local, today_local};
use pm_infra::ctx::Ctx;
use pm_infra::fs::{read_text, try_hold};
use pm_infra::guard::{grant_text, take_grant, GrantUse};
use pm_infra::log_store::append_entry;
use pm_infra::paths::{bare_repo_path, display, log_file, rel_to_repo, resolve_lenient, slot_path};
use pm_infra::process::{resolve_executable, ExecSearch};
use pm_infra::record_push::{Place, Planned};
use pm_infra::regression::{full_tests, judged, subject, uncommitted, NoSubject, Ran, Shown};
use pm_infra::release_run::{
    can_advance, catch_up, copy_at, delete_tag_lines, evidence, find_site, is_tag_name, land, look, on_remote, prepare_commit, push_branch, push_tag, read_confirmation,
    release_repo, release_repos, remote_tag, remove_copy, stops, was_shown, write_confirmation, write_shown, Site, Want,
};
use pm_infra::session_board::records_of;
use pm_infra::session_commit::with_slot_lock;
use pm_infra::session_store::{caller, sessions_in_env};
use pm_infra::shell_run::{run_logged_until, run_shown_until, shell_command};
use pm_pycompat::width::pad_display;
use std::path::{Path, PathBuf};

/// 단계 이름 칸의 너비.
const STEP_WIDTH: usize = 17;
const PUSH: &str = "push";
const RUN: &str = "run";
/// `publish --check` 의 "아직 공개하지 않았다".
const NOT_PUBLISHED: i64 = 1;
const LOG_KIND: &str = "release";
const COMMIT_LENGTH: std::ops::RangeInclusive<usize> = 7..=40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoArgs {
    pub version: String,
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub again: bool,
    pub commit: Option<String>,
    pub user_ack: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseCommand {
    Go(GoArgs),
    Push { target: String, repo: String, commit: String, user_ack: Option<String> },
    Run { repo: String, command: Vec<String>, user_ack: Option<String> },
}

const ABOUT: &str = "판 하나를 낸다. 같은 줄을 되풀이해 부르면 멈춘 곳부터 잇는다. 태그, 공개, 보호 브랜치는 사용자가 확인한 뒤에만 올린다.";
const AFTER_HELP: &str = "\
저장소의 릴리즈 명령은 `pm config verify <저장소> --release '<명령>'` 으로 적는다. 엔진은 저장소의 사본에서 그 뒤에 다음을 붙여 부른다.
  prepare <판>           판 값과 변경 기록을 고친다. 바뀐 파일이 릴리즈 커밋이 된다
  publish <판> --check   공개했으면 0, 아니면 1. 출력은 확인 글에 보인다
  publish <판>           공개한다
  after <판>             공개한 뒤의 일
사용자가 터미널에서 `PM_SKIP_LIVE_TEST=1` 과 `--user-ack <저장소>` 를 함께 주면 실제 환경 시험의 기록 없이 낸다.
PowerShell 에서는 `$env:PM_SKIP_LIVE_TEST='1'` 을 먼저 적는다.";

fn commit_text(text: &str) -> Result<String, String> {
    if COMMIT_LENGTH.contains(&text.len()) && text.chars().all(|character| character.is_ascii_hexdigit()) {
        return Ok(text.to_ascii_lowercase());
    }
    Err("커밋은 7자부터 40자까지의 16진수다".into())
}

pub fn release_command() -> Command {
    let repo = || value("repo").long("repo").value_name("저장소").help("저장소 이름");
    let commit = || value("commit").long("commit").value_name("커밋").value_parser(commit_text).help("시험한 커밋");
    let ack = || value("user_ack").long("user-ack").value_name("저장소").help("사용자의 터미널에서 확인한다. 값은 저장소의 이름이다. 세션에서는 받지 않는다");
    let push = Command::new(PUSH)
        .about("시험한 커밋 하나를 태그나 보호 브랜치 하나로 올린다. 사용자의 확인이 있어야 한다.")
        .arg(value("target").value_name("태그나 보호 브랜치").required(true).help("올릴 태그나 보호 브랜치 하나"))
        .arg(repo().required(true))
        .arg(commit().required(true))
        .arg(ack())
        .after_help(AFTER_HELP.lines().skip(5).collect::<Vec<_>>().join("\n"));
    let run = Command::new(RUN)
        .about("사용자의 확인을 받고 명령 하나를 셸 없이 돌린다. 저장소의 슬롯 안에서 부르면 그 폴더, 아니면 공용 저장소에서 돈다. 세션에서 부르면 되묻는 명령은 대답을 받지 못한다.")
        .after_help("터미널(/dev/tty)을 직접 열어 묻는 명령은 사용자의 터미널에서도 여기서는 대답할 수 없다. 그 명령을 pm 없이 직접 돌린다.")
        .arg(repo().required(true))
        .arg(ack())
        .arg(value("command").value_name("명령").num_args(1..).required(true).last(true).allow_hyphen_values(true).help("돌릴 명령. `--` 뒤에 적는다"));
    Command::new(RELEASE_COMMAND)
        .about(ABOUT)
        .after_help(AFTER_HELP)
        .disable_help_subcommand(true)
        .arg_required_else_help(true)
        .args_conflicts_with_subcommands(true)
        .subcommand_negates_reqs(true)
        .arg(value("version").value_name("판").required(true).help("낼 판. 예: v1.4.0"))
        .arg(repo().help("저장소가 둘 이상일 때 준다"))
        .arg(value("slot").long("slot").value_name("번호").value_parser(clap::value_parser!(i64).range(1..)).help("통합 브랜치를 든 슬롯이 둘 이상일 때 처음 한 번 준다"))
        .arg(flag("again", "again").help("원격의 통합 브랜치와 보호 브랜치를 합치고 새 릴리즈 커밋으로 다시 준비한다"))
        .arg(commit().help("이 커밋의 릴리즈일 때만 잇는다"))
        .arg(ack())
        .subcommands([push, run])
}

pub fn parse_release(matches: &ArgMatches) -> PmCommand {
    let text = |m: &ArgMatches, id: &str| m.get_one::<String>(id).cloned();
    let must = |m: &ArgMatches, id: &str| text(m, id).expect("clap 이 확인한 필수 인자");
    PmCommand::Release(match matches.subcommand() {
        None => ReleaseCommand::Go(GoArgs {
            version: must(matches, "version"),
            repo: text(matches, "repo"),
            slot: matches.get_one::<i64>("slot").copied(),
            again: matches.get_flag("again"),
            commit: text(matches, "commit"),
            user_ack: text(matches, "user_ack"),
        }),
        Some((PUSH, m)) => ReleaseCommand::Push { target: must(m, "target"), repo: must(m, "repo"), commit: must(m, "commit"), user_ack: text(m, "user_ack") },
        Some((_, m)) => ReleaseCommand::Run { repo: must(m, "repo"), command: m.get_many::<String>("command").expect("필수 인자").cloned().collect(), user_ack: text(m, "user_ack") },
    })
}

// ── 멈춤 ──────────────────────────────────────────────────────────────────

/// 끝까지 가지 못한 까닭.
enum Halt {
    /// 까닭과 할 일.
    Stops(Vec<Stop>),
    /// 사용자의 확인이 없다. 확인 글이다.
    Unconfirmed(Vec<String>),
    /// Ctrl+C.
    Interrupted,
    Failed(PmError),
}

impl From<PmError> for Halt {
    fn from(error: PmError) -> Halt {
        Halt::Failed(error)
    }
}

impl From<EngineError> for Halt {
    fn from(error: EngineError) -> Halt {
        Halt::Failed(error.into())
    }
}

impl From<Stop> for Halt {
    fn from(stop: Stop) -> Halt {
        Halt::Stops(vec![stop])
    }
}

/// 까닭이 있으면 멈춘다.
fn none_left(stops: Vec<Stop>) -> Result<(), Halt> {
    if stops.is_empty() { Ok(()) } else { Err(Halt::Stops(stops)) }
}

/// 돌린 결과를 종료 코드로. `again` 은 풀고 다시 부를 줄이다.
fn finish(ctx: &Ctx, result: Result<(), Halt>, again: Option<&str>) -> Result<Exit, PmError> {
    let mut lines = match result {
        Ok(()) => return Ok(Exit::Success),
        Err(Halt::Interrupted) => return Ok(Exit::Interrupted),
        Err(Halt::Failed(error)) => return Err(error),
        Err(Halt::Unconfirmed(lines)) => {
            lines.iter().for_each(|line| ctx.out.err_line(line));
            return Ok(Exit::Rejected);
        }
        Err(Halt::Stops(stops)) => stops.iter().flat_map(Stop::lines).collect::<Vec<_>>(),
    };
    lines.extend(again.map(|line| format!("끝나면 다시: `{line}`")));
    lines.iter().for_each(|line| ctx.out.err_line(line));
    Ok(Exit::Rejected)
}

pub fn run(ctx: &Ctx, command: &ReleaseCommand) -> Result<Exit, PmError> {
    let guard = interrupt_guard()?;
    refuse_in_sandbox(ctx)?;
    let stop = || guard.interrupted();
    match command {
        ReleaseCommand::Go(args) => {
            let again = again_line(&args.version, args.repo.as_deref());
            finish(ctx, go(ctx, args, &again, &stop), Some(&again))
        }
        ReleaseCommand::Push { target, repo, commit, user_ack } => {
            let again = format!("pm release push {target} --repo {repo} --commit {commit}");
            finish(ctx, push(ctx, target, repo, commit, user_ack.as_deref(), &again, &stop), Some(&again))
        }
        ReleaseCommand::Run { repo, command, user_ack } => finish(ctx, run_one(ctx, repo, command, user_ack.as_deref(), &stop), None),
    }
}

fn again_line(version: &str, repo: Option<&str>) -> String {
    format!("pm release {version}{}", repo.map(|repo| format!(" --repo {repo}")).unwrap_or_default())
}

// ── 부른 쪽과 확인 ────────────────────────────────────────────────────────

/// 부른 쪽. 세션 번호가 하나라도 있으면 세션이다.
struct Asker {
    sessions: Vec<String>,
    /// 등록한 세션의 task.
    task: Option<String>,
    /// 터미널의 확인.
    acked: bool,
    /// 터미널에서 실제 환경 시험의 기록 없이 내도록 허락했다.
    without_live: bool,
}

/// 세션이 확인을 스스로 주었으면 멈춘다.
fn asker(ctx: &Ctx, user_ack: Option<&str>) -> Result<Asker, Halt> {
    let sessions: Vec<String> = sessions_in_env(ctx.env)?.into_iter().map(|(_, session)| session).collect();
    let skip = switched_on(ctx.env, SKIP_LIVE_TEST);
    if !sessions.is_empty() && (user_ack.is_some() || skip) {
        let given = if user_ack.is_some() { USER_ACK_OPTION } else { SKIP_LIVE_TEST };
        return Err(Stop::new(format!("세션에서는 {given} 를 받지 않는다. 그것을 빼고 부르면 사용자가 이 세션의 입력창에 적을 줄이 나온다"), &[]).into());
    }
    let task = caller(&ctx.home, ctx.env)?.map(|row| row.task);
    Ok(Asker { sessions, task, acked: user_ack.is_some(), without_live: user_ack.is_some() && skip })
}

/// `--user-ack` 의 값이 저장소의 이름이 아니면 멈춘다.
fn same_repo(user_ack: Option<&str>, repo: &str) -> Result<(), Halt> {
    match user_ack {
        Some(given) if given != repo => Err(Stop::new(format!("{USER_ACK_OPTION} 의 값 {given} 이 저장소의 이름과 다르다"), &[&format!("맞는 값은 `{USER_ACK_OPTION} {repo}`")]).into()),
        _ => Ok(()),
    }
}

/// 확인받을 일 하나.
struct Ask<'a> {
    /// 사용자가 적을 줄의 낱말들.
    line: &'a [String],
    /// 확인한 뒤 이 세션이 다시 부를 줄.
    again: &'a str,
    /// 사용자가 터미널에서 확인하며 칠 줄.
    terminal: &'a str,
    /// 확인하는 내용. 보인 뒤에 달라지면 확인을 쓰지 않는다.
    what: &'a [String],
}

/// 확인하는 방법의 줄들. 세션에 보이면 무엇을 보였는지 적어 둔다.
fn how_to_confirm(ctx: &Ctx, asker: &Asker, ask: &Ask) -> Result<Vec<String>, Halt> {
    if asker.sessions.is_empty() {
        return Ok(vec![format!("확인하면 터미널에서: `{}`", ask.terminal)]);
    }
    let text = confirming_text(ask)?;
    write_shown(&ctx.home, &asker.sessions, ask.line, ask.what)?;
    Ok(vec!["확인하면 사용자가 이 세션의 입력창에 아래 줄을 그대로 적는다.".to_string(), format!("  {text}"), format!("적은 뒤 다시: `{}`", ask.again)])
}

fn confirming_text(ask: &Ask) -> Result<String, Halt> {
    Ok(grant_text(ask.line).map_err(|reason| Stop::new(format!("이 명령은 사용자가 확인할 한 줄로 적을 수 없다. {reason}"), &["스크립트 파일 하나로 만들어 그 파일을 부른다"]))?)
}

/// 사용자의 확인을 하나 쓴다. 없거나 쓸 수 없으면 까닭과 `shown` 과 확인하는 방법을 보이고 멈춘다.
fn take_confirmation(ctx: &Ctx, asker: &Asker, ask: &Ask, shown: impl FnOnce() -> Vec<String>) -> Result<(), Halt> {
    if asker.acked {
        return Ok(());
    }
    let mut why = None;
    if !asker.sessions.is_empty() {
        confirming_text(ask)?;
        why = match take_grant(&ctx.home, &asker.sessions, ask.line)? {
            GrantUse::Used if was_shown(&ctx.home, &asker.sessions, ask.line, ask.what)? => return Ok(()),
            GrantUse::Used => Some("받은 확인을 쓰지 않았다. 지금 하려는 일이 앞에 보인 것과 다르다".to_string()),
            GrantUse::Forged => Some("받은 확인을 쓰지 않았다. 확인의 기록이 입력 훅이 쓴 꼴이 아니다".to_string()),
            GrantUse::Unproven(reason) => Some(format!("받은 확인을 쓰지 않았다. {reason}. 사용자가 터미널에서 확인할 수 있다: `{}`", ask.terminal)),
            GrantUse::Absent => None,
        };
    }
    Err(Halt::Unconfirmed([why.into_iter().collect(), shown(), how_to_confirm(ctx, asker, ask)?].concat()))
}

// ── 함께 쓰는 것 ──────────────────────────────────────────────────────────

fn step(ctx: &Ctx, name: &str, text: &str) {
    ctx.out.line(&format!("  {} {text}", pad_display(name, STEP_WIDTH - 1)));
}

/// 그 커밋의 CI 를 떼어 낸 프로세스가 지켜보게 한다. 이미 지켜보는 것이 있으면 새것이 스스로 끝난다.
fn watch_ci(ctx: &Ctx, site: &Site, commit: &str, branch: &str, release: bool) -> Result<bool, PmError> {
    let program = std::env::current_exe().map_err(|error| EngineError::new("OS 오류", format!("이 pm 의 자리를 읽지 못했다: {error}")))?;
    start_ci(ctx, &site.task, &site.repo, commit, branch, release, &program)
}

/// log 에 그 제목의 릴리즈 항목이 있는가. task 는 보지 않는다.
fn has_entry(text: &str, title: &str) -> bool {
    let subjects = text.lines().filter_map(|line| line.strip_prefix("## [")?.split_once(&format!("] {LOG_KIND} | ")).map(|(_, subject)| subject));
    let titles = subjects.map(|subject| if subject.starts_with("(task:") { subject.split_once(") — ").map_or(subject, |(_, title)| title) } else { subject });
    titles.into_iter().any(|found| found.trim_end() == title)
}

/// log 에 릴리즈 항목 하나를 적고 올린다. `once` 면 같은 제목의 항목이 이미 있을 때 적지 않는다.
fn write_log(ctx: &Ctx, task: &str, title: &str, body: &str, once: bool) -> Result<(), PmError> {
    let log = log_file(&ctx.home);
    let entry = build_log_entry(LOG_KIND, Some(task).filter(|task| !task.is_empty()), title, body, &today_local(ctx.clock)?);
    record(ctx, Place::Home, &mut |_, edits| {
        let there = edits.read(&log)?.ok_or_else(|| EngineError::new("OS 오류", format!("기록 파일 없음: {}", rel_to_repo(&ctx.home, &log))))?;
        if !(once && has_entry(&String::from_utf8_lossy(&there), title)) {
            append_entry(edits, &log, &entry)?;
        }
        Ok(Planned::Go { message: format!("log {LOG_KIND}: {title}"), done: format!("✓ log 에 적었다: {title}") })
    })
    .map(drop)
}

const WITHOUT_LIVE_NOTE: &str = " 실제 환경 시험 없이 냈다(사용자가 터미널에서 허락).";

/// 실제 환경 시험의 기록이 모자라 예외 허락을 쓰는가.
fn uses_exception(asker: &Asker, evidence: &Evidence) -> bool {
    asker.without_live && !matches!(evidence.live, LiveState::Passed { .. } | LiveState::NotUsed)
}

/// CI 가 도는 중이면 끝을 알리게 하고, 까닭이 있으면 멈춘다.
fn stop_on_evidence(ctx: &Ctx, site: &Site, commit: &str, evidence: &Evidence, stops: Vec<Stop>) -> Result<(), Halt> {
    if evidence.ci == CiState::Running {
        watch_ci(ctx, site, commit, &site.branch, true)?;
    }
    none_left(stops)
}

// ── pm release push ───────────────────────────────────────────────────────

fn push(ctx: &Ctx, target: &str, repo: &str, commit: &str, user_ack: Option<&str>, again: &str, stop: &dyn Fn() -> bool) -> Result<(), Halt> {
    let asker = asker(ctx, user_ack)?;
    let repo = release_repo(&ctx.home, Some(repo), &|repo| format!("pm release push {target} --repo {repo} --commit {commit}"))??;
    same_repo(user_ack, &repo)?;
    let site = find_site(ctx, asker.task.as_deref(), &repo, None, Want::Commit(commit))??;
    let commit = site.commit(ctx, commit)?.ok_or_else(|| Stop::new(format!("커밋 {commit} 을 찾지 못했다"), &[]))?;
    let is_branch = repo_protected(&ctx.home, &repo)?.iter().any(|name| name == target);
    let mut stops = Vec::new();
    let done = if is_branch {
        if !can_advance(ctx, &site, target, &commit)? {
            stops.push(Stop::new(format!("원격의 {target} 에 커밋 {} 에 없는 커밋이 있다", short(&commit)), &[&format!("그 브랜치를 {} 에 합친 뒤의 커밋으로 부른다", site.branch)]));
        }
        site.holds(ctx, target, &commit)?
    } else {
        if on_remote(ctx, &site, target)? || target == site.branch {
            return Err(Stop::new(format!("{target} 은 보호 브랜치가 아닌 브랜치의 이름이다. 태그로 올리지 않는다"), &[]).into());
        }
        if !is_tag_name(ctx, &site, target)? {
            return Err(Stop::new(format!("{target} 은 태그로 쓸 수 없는 이름이다"), &[]).into());
        }
        let there = remote_tag(ctx, &site, target)??;
        if let Some(other) = there.as_ref().filter(|there| **there != commit) {
            stops.push(Stop { why: format!("원격의 태그 {target} 이 다른 커밋 {} 을 가리킨다", short(other)), next: delete_tag_lines(&repo, target) });
        }
        there.as_deref() == Some(commit.as_str())
    };
    if done {
        ctx.out.line(&format!("{target} 은 이미 커밋 {} 로 올라가 있다", short(&commit)));
        return Ok(());
    }
    let evidence = evidence(ctx, &site, &commit, true, stop)?;
    if stop() {
        return Err(Halt::Interrupted);
    }
    let exception = uses_exception(&asker, &evidence);
    // 통합 브랜치 자신이면 실제 환경 시험은 보이기만 한다.
    stops.extend(evidence_stops(target, &repo, &commit, &evidence, target != site.branch && !exception, None));
    stop_on_evidence(ctx, &site, &commit, &evidence, stops)?;
    let kind = if is_branch { "보호 브랜치" } else { "태그" };
    let ask = Ask { line: &push_line(target, &repo, &commit), again, terminal: &format!("{again} {USER_ACK_OPTION} {repo}"), what: &[target.to_string(), commit.clone()] };
    take_confirmation(ctx, &asker, &ask, || {
        let ask = format!("멈춤: 사용자의 확인이 필요하다. 확인하면 {kind} {target} 을 커밋 {} 로 올린다. 되돌리기 어렵다.", short(&commit));
        [vec![ask], evidence_lines(&commit, &site.branch, &evidence)].concat()
    })?;
    if is_branch { push_branch(ctx, &site, target, &commit)?? } else { push_tag(ctx, &site, target, &commit)?? }
    ctx.out.line(&format!("{kind} {target} 을 커밋 {} 로 올렸다", short(&commit)));
    if !watch_ci(ctx, &site, &commit, target, !is_branch)? {
        ctx.out.line("CI 없음");
    }
    let title = if is_branch { format!("{repo} {target}") } else { format!("{repo} {target} 태그") };
    let note = if exception { WITHOUT_LIVE_NOTE } else { "" };
    let body = format!("`{}` 종료 0. 커밋 {commit}.{note}", push_line(target, &repo, &commit).join(" "));
    Ok(write_log(ctx, &site.task, &title, &body, false).map_err(|error| after_the_fact(error, &format!("{target} 은 올라갔다")))?)
}

/// 바깥 일을 마친 뒤에 log 를 올리지 못한 거절.
fn after_the_fact(error: PmError, done: &str) -> PmError {
    match error {
        PmError::Reject(text) => PmError::Reject(format!("{text}\n{done}. log 만 올리지 못했다. 까닭을 풀고 `pm log add {LOG_KIND} '<제목>' '<글>'` 로 적는다")),
        error => error,
    }
}

// ── pm release run ────────────────────────────────────────────────────────

/// 명령이 도는 폴더와 그 슬롯. 지금 폴더가 그 저장소의 슬롯 안이면 지금 폴더, 아니면 공용 저장소다. PM 홈에서 돌리면 `gh` 가 PM 홈의 원격을 본다.
fn run_folder(ctx: &Ctx, repo: &str) -> Result<(PathBuf, Option<String>), PmError> {
    let here = resolve_lenient(ctx.cwd)?;
    for lease in records_of(ctx)?.leases.iter().filter(|lease| lease.repo == repo) {
        if here.starts_with(resolve_lenient(&slot_path(&ctx.home, &lease.slot))?) {
            return Ok((here, Some(lease.slot.clone())));
        }
    }
    Ok((bare_repo_path(&ctx.home, repo), None))
}

/// 세션에서 부른 명령이 실패했을 때 할 일. 되묻는 명령은 세션에서 끝날 수 없다.
fn unanswered(sessions: &[String], terminal: &str) -> Vec<String> {
    let text = format!("일회용 번호나 비밀번호를 묻는 명령이면 세션에서는 답할 수 없다. 사용자가 터미널에서: `{terminal}`");
    if sessions.is_empty() { Vec::new() } else { vec![text] }
}

fn run_one(ctx: &Ctx, repo: &str, command: &[String], user_ack: Option<&str>, stop: &dyn Fn() -> bool) -> Result<(), Halt> {
    let sessions: Vec<String> = sessions_in_env(ctx.env)?.into_iter().map(|(_, session)| session).collect();
    if !sessions.is_empty() && user_ack.is_some() {
        return Err(Stop::new(format!("세션에서는 {USER_ACK_OPTION} 를 받지 않는다. 그것을 빼고 부르면 사용자가 이 세션의 입력창에 적을 줄이 나온다"), &[]).into());
    }
    let row = caller(&ctx.home, ctx.env)?;
    let asker = Asker { sessions, task: row.map(|row| row.task), acked: user_ack.is_some(), without_live: false };
    let shown = shlex_join(&command.iter().map(String::as_str).collect::<Vec<_>>());
    let line = |repo: &str| format!("pm release run --repo {repo} -- {shown}");
    let repo = release_repo(&ctx.home, Some(repo), &line)??;
    same_repo(user_ack, &repo)?;
    let (folder, slot) = run_folder(ctx, &repo)?;
    let place = rel_to_repo(&ctx.home, &folder).replace('\\', "/");
    let search = ExecSearch { path: ctx.env.get_os("PATH"), pathext: ctx.env.get("PATHEXT")?, base: &folder };
    let program = resolve_executable(&command[0], &search).map_err(|error| Stop::new(error.to_string(), &[]))?;
    let words = run_line(&repo, command);
    let terminal = format!("pm release run --repo {repo} {USER_ACK_OPTION} {repo} -- {shown}");
    let again = line(&repo);
    let text = || vec!["멈춤: 사용자의 확인이 필요하다. 확인하면 다음 명령을 한 번 돌린다.".to_string(), format!("  명령  {shown}"), format!("  폴더  {place}")];
    take_confirmation(ctx, &asker, &Ask { line: &words, again: &again, terminal: &terminal, what: &[display(&folder)] }, text)?;
    let mut child = std::process::Command::new(program);
    child.args(&command[1..]);
    let Some(rc) = run_shown_until(ctx, &folder, child, asker.sessions.is_empty(), stop)? else { return Err(Halt::Interrupted) };
    let at = match &slot {
        Some(slot) => format!("폴더 {place}, 커밋 {}", pm_infra::regression::head_of(ctx, &slot_path(&ctx.home, slot))?),
        None => format!("폴더 {place}"),
    };
    let body = format!("`{}` 종료 {rc}. {at}.", shown.replace(['\r', '\n'], " "));
    let logged = write_log(ctx, asker.task.as_deref().unwrap_or_default(), &format!("{repo} 배포 명령"), &body, false);
    logged.map_err(|error| after_the_fact(error, &format!("명령은 이미 돌았다 (종료 {rc})")))?;
    if rc != 0 {
        return Err(Stop { why: format!("명령이 종료 {rc} 로 끝났다. 다시 하려면 사용자가 다시 확인한다"), next: unanswered(&asker.sessions, &terminal) }.into());
    }
    Ok(())
}

// ── pm release <판> ───────────────────────────────────────────────────────

/// 판 하나의 릴리즈.
struct Release<'a, 'c> {
    ctx: &'a Ctx<'c>,
    site: Site,
    version: &'a str,
    /// 이 판을 부르는 줄.
    line: String,
    /// 저장소의 릴리즈 명령.
    command: Option<String>,
    /// 부른 세션들. 터미널이면 비어 있다.
    sessions: &'a [String],
    stop: &'a dyn Fn() -> bool,
}

impl Release<'_, '_> {
    fn unbroken(&self) -> Result<(), Halt> {
        if (self.stop)() { Err(Halt::Interrupted) } else { Ok(()) }
    }

    fn command_line(&self, action: &str) -> Option<String> {
        self.command.as_ref().map(|command| format!("{command} {action}"))
    }

    /// 릴리즈 명령 하나를 사본에서 돌린다. 출력은 화면에 낸다. 0 이 아니면 멈춘다.
    fn call(&self, copy: &Path, action: &str) -> Result<(), Halt> {
        let Some(command) = self.command_line(action) else { return Ok(()) };
        self.ctx.out.line(&format!("$ {command}"));
        let rc = run_shown_until(self.ctx, copy, shell_command(&command)?, self.sessions.is_empty(), self.stop)?;
        self.unbroken()?;
        match rc {
            None => Err(Halt::Interrupted),
            Some(0) => Ok(()),
            Some(rc) => Err(Stop { why: format!("`{command}` 이 종료 {rc} 로 끝났다"), next: unanswered(self.sessions, &self.line) }.into()),
        }
    }

    /// (공개했는가, 명령이 낸 줄들). 릴리즈 명령이 없으면 None 이다.
    fn published(&self, commit: &str) -> Result<Option<(bool, Vec<String>)>, Halt> {
        let Some(command) = self.command_line(&format!("publish {} --check", self.version)) else { return Ok(None) };
        let copy = copy_at(self.ctx, &self.site, commit)?;
        let log = self.ctx.home.local_dir.join("tmp").join(format!("release-check-{}.log", self.site.repo));
        remove_file(&log)?;
        let rc = run_logged_until(self.ctx, &copy, &command, &[], &log, self.stop)?;
        self.unbroken()?;
        // 첫 줄은 돌린 명령이다.
        let text = String::from_utf8_lossy(&std::fs::read(&log).map_err(|error| EngineError::from(pm_infra::fs::FsError::io(error, &log)))?).into_owned();
        let lines: Vec<String> = text.lines().skip(1).map(str::to_string).collect();
        remove_file(&log)?;
        match rc {
            None => Err(Halt::Interrupted),
            Some(0) => Ok(Some((true, lines))),
            Some(NOT_PUBLISHED) => Ok(Some((false, lines))),
            Some(rc) => {
                let why = format!("공개했는지 알 수 없다. `{command}` 이 종료 {rc} 로 끝났다");
                Err(Halt::Stops(vec![Stop { why, next: lines }]))
            }
        }
    }

    /// 올릴 보호 브랜치가 모두 그 커밋을 담고 있는가.
    fn branches_done(&self, commit: &str) -> Result<bool, PmError> {
        for name in &self.site.targets {
            if !self.site.holds(self.ctx, name, commit)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn title(&self) -> String {
        format!("{} {}", self.site.repo, self.version)
    }

    fn logged(&self) -> Result<bool, PmError> {
        let log = log_file(&self.ctx.home);
        Ok(has_entry(&read_text(&log).map_err(EngineError::from)?, &self.title()))
    }

    /// 슬롯 잠금 안에서. 기다리다 끊기면 멈춘다.
    fn in_slot<T>(&self, doing: &str, body: impl FnOnce() -> Result<Result<T, Halt>, PmError>) -> Result<T, Halt> {
        with_slot_lock(self.ctx, &self.site.slot, doing, self.stop, body)?.ok_or(Halt::Interrupted)?
    }

    /// 릴리즈 커밋의 전체 시험. 기록이 없고 통합 슬롯이 그 커밋에 있을 때만 돌린다. 슬롯 잠금 안에서 부른다.
    fn test(&self, commit: &str) -> Result<(), Halt> {
        if self.site.head(self.ctx)? != commit {
            return Ok(());
        }
        let subject = match subject(self.ctx, &self.site.tree, "HEAD")? {
            Ok(subject) => subject,
            Err(NoSubject::Refused(reason)) => return Err(Stop::new(reason, &[]).into()),
            Err(NoSubject::NotATarget) => return Err(Stop::new(format!("{} 은 등록한 저장소의 폴더가 아니다", self.site.slot), &[]).into()),
        };
        if judged(self.ctx, &subject)? != Verdict::Missing {
            return Ok(());
        }
        let dirty = uncommitted(self.ctx, &subject)?;
        match full_tests(self.ctx, &subject, &dirty, None, Shown::Screen, self.stop)? {
            Ran::Kept(_) | Ran::Judged(_) => Ok(()),
            Ran::Changed(files) => Err(Stop::new(changed_text(&files), &[]).into()),
            Ran::Unrecorded(_) => Err(Stop::new(format!("{} 에 커밋하지 않은 변경이 있어 전체 시험을 적지 않았다: {}", self.site.slot, dirty.join(", ")), &[]).into()),
            Ran::Stopped => Err(Halt::Interrupted),
        }
    }

    /// 2단계. 릴리즈 커밋을 만들어 넣고 전체 시험까지 한다.
    fn prepare(&self, tip: &str) -> Result<String, Halt> {
        let (ctx, site) = (self.ctx, &self.site);
        let copy = copy_at(ctx, site, tip)?;
        self.call(&copy, &format!("prepare {}", self.version))?;
        let commit = prepare_commit(ctx, site, self.version, tip, &copy)?;
        self.unbroken()?;
        self.in_slot("릴리즈 준비", || {
            let shared = match land(ctx, site, tip, &commit)? {
                Ok(shared) => shared,
                Err(stop) => return Ok(Err(stop.into())),
            };
            let done = if shared { format!("에 올렸다 ({})", site.slot) } else { format!("의 다음 커밋으로 {} 에 두었다. 확인 뒤에 올린다", site.slot) };
            step(ctx, "2 준비", &format!("릴리즈 커밋 {} 를 만들어 {}{done}", short(&commit), site.branch));
            if shared {
                watch_ci(ctx, site, &commit, &site.branch, true)?;
            }
            Ok(self.test(&commit))
        })?;
        Ok(commit)
    }

    /// 3단계와 4단계. 확인 기록을 돌려준다.
    fn confirm(&self, asker: &Asker, commit: &str, given: Option<&str>) -> Result<Confirmation, Halt> {
        let (ctx, site) = (self.ctx, &self.site);
        let command = self.command.clone().unwrap_or_default();
        let kept = read_confirmation(&ctx.home, &site.repo, self.version)?.filter(|kept| kept.covers(&site.repo, self.version, commit, &command));
        let evidence = evidence(ctx, site, commit, kept.is_none(), self.stop)?;
        self.unbroken()?;
        step(ctx, "3 시험", &evidence_summary(&evidence));
        let exception = uses_exception(asker, &evidence);
        let live_needed = !exception && !kept.as_ref().is_some_and(|kept| kept.without_live_test);
        let again = format!("{} --again", self.line);
        stop_on_evidence(ctx, site, commit, &evidence, evidence_stops(self.version, &site.repo, commit, &evidence, live_needed, Some(&again)))?;
        if let Some(kept) = kept {
            step(ctx, "4 사용자의 확인", &format!("받음 ({})", kept.at));
            return Ok(kept);
        }
        // 공개했는지 알 수 없으면 확인을 쓰기 전에 멈춘다.
        let preview = self.published(commit)?;
        let text = || {
            let publish = self.command_line(&format!("publish {}", self.version));
            let will = [
                Some(format!("태그 {} 올리기", self.version)),
                publish.as_ref().map(|_| "태그의 CI 가 통과하면 공개하기".to_string()),
                (!site.targets.is_empty()).then(|| format!("{} 올리기", site.targets.join(", "))),
            ];
            let will: Vec<String> = will.into_iter().flatten().collect();
            let mut lines = vec![format!("멈춤: 사용자의 확인이 필요하다. 확인하면 차례로 한다: {}. 되돌리기 어렵다.", will.join(", "))];
            if let Some(given) = given {
                lines.insert(0, format!("멈춤: 준 커밋 {given} 이 릴리즈 커밋 {} 이 아니다", short(commit)));
            }
            lines.extend(evidence_lines(commit, &site.branch, &evidence));
            lines.push(evidence_line("공개 명령", publish.as_deref().unwrap_or("없음")));
            lines.extend(preview.iter().flat_map(|(_, shown)| shown).map(|line| format!("    {line}")));
            lines
        };
        let words = go_line(self.version, (release_repos(&ctx.home)?.len() > 1).then_some(site.repo.as_str()), commit);
        let ask = Ask { line: &words, again: &self.line, terminal: &format!("{} {USER_ACK_OPTION} {}", self.line, site.repo), what: &[commit.to_string(), command.clone()] };
        if given.is_some() {
            // 다른 커밋을 적은 호출에는 확인을 쓰지 않는다.
            return Err(Halt::Unconfirmed([text(), how_to_confirm(ctx, asker, &ask)?].concat()));
        }
        take_confirmation(ctx, asker, &ask, text)?;
        let confirmation = Confirmation {
            repo: site.repo.clone(),
            version: self.version.into(),
            commit: commit.into(),
            command,
            at: now_local(ctx.clock)?,
            without_live_test: exception,
        };
        write_confirmation(&ctx.home, &confirmation)?;
        step(ctx, "4 사용자의 확인", &format!("받음 ({})", confirmation.at));
        Ok(confirmation)
    }

    /// 5단계부터 7단계.
    fn publish(&self, commit: &str, tagged: bool) -> Result<(), Halt> {
        let (ctx, site, version) = (self.ctx, &self.site, self.version);
        if tagged {
            step(ctx, "5 태그", "이미 올라가 있다");
        } else {
            push_tag(ctx, site, version, commit)??;
            step(ctx, "5 태그", "올렸다");
            self.unbroken()?;
        }
        let published = self.published(commit)?;
        if published.as_ref().is_some_and(|(done, _)| *done) {
            step(ctx, "6 공개", "이미 공개했다");
        } else {
            self.tag_ci(commit, tagged)?;
            if published.is_some() {
                self.call(&copy_at(ctx, site, commit)?, &format!("publish {version}"))?;
                step(ctx, "6 공개", "공개했다");
            } else {
                step(ctx, "6 공개", "공개 명령 없음");
            }
        }
        if site.targets.is_empty() {
            step(ctx, "7 보호 브랜치", "보호 브랜치 없음");
        }
        for name in &site.targets {
            if site.holds(ctx, name, commit)? {
                step(ctx, "7 보호 브랜치", &format!("{name} 은 이미 올라가 있다"));
                continue;
            }
            if let Err(mut stop) = push_branch(ctx, site, name, commit)? {
                stop.next.push(if can_advance(ctx, site, name, commit)? {
                    "서버가 받지 않는 브랜치면 그 서버의 방법으로 릴리즈 커밋을 그대로 합친다".to_string()
                } else {
                    format!("{name} 에 릴리즈에 없는 커밋이 있다. 그 브랜치를 합친 {} 의 커밋으로 `pm release push {name} --repo {} --commit <커밋>`", site.branch, site.repo)
                });
                return Err(stop.into());
            }
            step(ctx, "7 보호 브랜치", &format!("{name} 을 올렸다"));
            self.unbroken()?;
        }
        Ok(())
    }

    /// 태그의 CI 가 통과했을 때만 지나간다. 방금 올린 태그면 언제나 끝나기를 기다린다.
    fn tag_ci(&self, commit: &str, tagged: bool) -> Result<(), Halt> {
        let (ctx, site, version) = (self.ctx, &self.site, self.version);
        if repo_ci(&ctx.home, &site.repo)?.is_none() {
            return Ok(());
        }
        let state = if tagged { ci_state(ctx, &site.repo, commit, version, self.stop)? } else { CiState::Running };
        self.unbroken()?;
        match state {
            CiState::NoCommand | CiState::Passed => Ok(()),
            CiState::Running | CiState::NotPushed => {
                step(ctx, "6 공개", "태그의 CI 가 도는 중");
                watch_ci(ctx, site, commit, version, true)?;
                Err(Stop::new("태그의 CI 가 끝나야 공개한다. 끝나면 알림이 온다", &[]).into())
            }
            CiState::Failed(log) => {
                step(ctx, "6 공개", "태그의 CI 가 실패했다");
                let mut next = vec!["러너의 탓이면 그 서버에서 CI 를 다시 돌리고 같은 줄을 부른다".to_string(), "코드의 탓이면 태그를 지우고, 고쳐 합친 뒤 다시 준비한다".to_string()];
                next.extend(delete_tag_lines(&site.repo, version));
                next.push(format!("`{} --again`", self.line));
                Err(Halt::Stops(vec![Stop { why: format!("태그의 CI 가 실패했다. 공개하지 않았다. 출력 {log}"), next }]))
            }
        }
    }

    /// 8단계.
    fn wrap_up(&self, commit: &str) -> Result<(), Halt> {
        let (ctx, site) = (self.ctx, &self.site);
        if self.logged()? {
            step(ctx, "8 마무리", "이미 마쳤다");
        } else {
            if self.command.is_some() {
                self.call(&copy_at(ctx, site, commit)?, &format!("after {}", self.version))?;
            }
            let kept = read_confirmation(&ctx.home, &site.repo, self.version)?.filter(|kept| kept.commit == commit);
            let up = [&["태그".to_string()][..], &self.command.iter().map(|_| "공개".to_string()).collect::<Vec<_>>(), &site.targets].concat().join(", ");
            let mut body = format!("커밋 {commit} 의 {up} 을 올렸다.");
            if let Some(kept) = &kept {
                body += &format!(" 사용자의 확인 {}.", kept.at);
                body += if kept.without_live_test { WITHOUT_LIVE_NOTE } else { "" };
            }
            write_log(ctx, &site.task, &self.title(), &body, true)?;
            step(ctx, "8 마무리", "마쳤다");
        }
        // 모든 단계를 마친 뒤의 정리다. 다음 릴리즈가 같은 자리를 다시 쓴다.
        if let Err(error) = remove_copy(&ctx.home, &site.repo) {
            ctx.out.err_line(&format!("릴리즈 사본을 지우지 못했다. {}", problem_text(&EngineError::from(error).into())));
        }
        Ok(())
    }
}

fn remove_file(path: &Path) -> Result<(), EngineError> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(pm_infra::fs::FsError::io(error, path).into()),
        _ => Ok(()),
    }
}

fn go(ctx: &Ctx, args: &GoArgs, line: &str, stop: &dyn Fn() -> bool) -> Result<(), Halt> {
    if let Some(problem) = version_problem(&args.version) {
        return Err(Stop::new(problem, &[]).into());
    }
    let asker = asker(ctx, args.user_ack.as_deref())?;
    let repo = release_repo(&ctx.home, args.repo.as_deref(), &|repo| again_line(&args.version, Some(repo)))??;
    same_repo(args.user_ack.as_deref(), &repo)?;
    let lock = ctx.home.local_dir.join("release").join(format!("{repo}.lock"));
    let Some(_held) = try_hold(&lock).map_err(EngineError::from)? else {
        return Err(Stop::new(format!("다른 호출이 저장소 {repo} 의 릴리즈를 하는 중이다. 끝난 뒤 부른다"), &[]).into());
    };
    let site = find_site(ctx, asker.task.as_deref(), &repo, args.slot, Want::Release(&args.version))??;
    let command = repo_release(&ctx.home, &repo)?;
    ctx.out.line(&format!("릴리즈 {} ({repo}, 통합 브랜치 {})", args.version, site.branch));
    let release = Release { ctx, site, version: &args.version, line: line.to_string(), command, sessions: &asker.sessions, stop };
    let seen = look(ctx, &release.site, &args.version)??;
    release.unbroken()?;
    let tagged = seen.release.as_ref().filter(|commit| seen.tag.as_ref() == Some(*commit)).cloned();
    if let Some(commit) = tagged.as_ref().filter(|_| !args.again) {
        // 다른 커밋을 준 호출은 끝난 릴리즈라도 멈춘다.
        if !args.commit.as_ref().is_some_and(|given| !commit.starts_with(given.as_str())) && release.branches_done(commit)? && release.published(commit)?.is_none_or(|(done, _)| done) {
            step(ctx, "1 확인", "태그, 공개, 보호 브랜치가 모두 올라가 있다");
            return release.wrap_up(commit);
        }
    }
    let published = match &tagged {
        Some(commit) if args.again => match release.published(commit)? {
            Some((done, _)) => done,
            None => release.logged()?,
        },
        _ => false,
    };
    let mut found = stops(ctx, &release.site, &args.version, line, &seen, args.again, published)?;
    let prepares = args.again || seen.release.is_none();
    if let Some(given) = args.commit.as_ref().filter(|_| prepares) {
        found.push(Stop::new(format!("커밋 {given} 의 릴리즈가 아니다. 이 호출은 새 릴리즈 커밋을 만든다"), &["`--commit` 을 빼고 부른다"]));
    }
    none_left(found)?;
    step(ctx, "1 확인", "됨");
    let commit = match seen.release.clone().filter(|_| !prepares) {
        Some(commit) => {
            step(ctx, "2 준비", &format!("릴리즈 커밋 {}", short(&commit)));
            release.in_slot("릴리즈의 전체 시험", || {
                // 다른 PC 가 태그를 올린 판이면 갈라진 슬롯은 그대로 둔다. 남은 단계는 태그의 커밋만 본다.
                if !seen.diverged {
                    if let Err(stop) = catch_up(ctx, &release.site, false)? {
                        return Ok(Err(stop.into()));
                    }
                }
                Ok(release.test(&commit))
            })?;
            commit
        }
        None => {
            let tip = release.in_slot("릴리즈 준비", || Ok(catch_up(ctx, &release.site, args.again)?.map_err(Halt::from)))?;
            release.unbroken()?;
            release.prepare(&tip)?
        }
    };
    let wrong = args.commit.as_deref().filter(|given| !commit.starts_with(given));
    release.confirm(&asker, &commit, wrong)?;
    release.publish(&commit, tagged.is_some())?;
    release.wrap_up(&commit)
}
