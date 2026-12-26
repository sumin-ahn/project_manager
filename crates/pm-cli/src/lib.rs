//! `pm` 명령 코드 (Python `board.py`·`cli/board_cmd.py`·`cli/board_dispatch.py` 대응).
//!
//! 흐름: 인자 해석 → (설치·갱신은 자기 흐름) 홈 찾기 → 틀린 저장소 가드·소유 홈 해석(`dispatch::pin_home`) → 명령 갈래와 맞춘 판 기록
//! 상태(풀린 홈)로 할 일(맞춤 갈래의 자동 맞추기·멈춤, 훅 갈래의 경고) → git 실행기 → 실행 맥락 → 명령 함수. 인자 해석이 홈 찾기보다
//! 먼저이고 git 실행기는 홈을 찾은 뒤 만든다. 실행 파일(`main.rs`)과 시험이 함께 부르는 진입은 `main_with` 하나다. 둘이 다른 것은
//! 시계와 git 실행기 감싸기뿐이다.

pub mod additional_reviewer;
pub mod adr;
mod auto_sync;
pub mod bootstrap;
pub mod cli;
pub mod domain;

mod add_harness_cmd;
mod apply_cmd;
mod assign_plan;
mod board;
mod board_cluster;
mod board_idea;
mod board_lint;
mod board_live_test;
mod board_new;
mod board_prefix;
mod board_init;
mod board_regression;
mod board_repin;
pub mod board_review;
mod board_round;
mod board_ticket;
mod clean_tmp;
mod config_adapter;
pub mod config_cli;
mod config_cmd;
pub mod config_console;
mod config_init;
mod config_models;
mod config_repo;
mod config_slots;
mod config_status;
mod config_tasks;
mod config_upstream;
mod config_verify;
mod delegate;
mod desktop;
pub mod delegate_cli;
mod delegate_raw;
mod delegate_sub;
pub mod delegate_sub_cli;
mod delegate_ticket;
mod dispatch;
pub mod cluster_close;
mod handoff;
pub mod hook;
mod hook_git;
mod import_cli;
mod import_cmd;
pub mod log;
mod old_names;
mod record;
mod release_cmd;
mod rename_cmd;
mod review_overlap;
mod session_assign;
mod session_cmd;
mod session_full_test;
mod session_list;
mod session_submit;
mod session_submit_pm;
mod task_args;
pub mod spike;
mod text_arg;
pub mod ticket_finish;
#[cfg(test)]
mod test_git;
mod update;
mod worktree_cmd;

use cli::{BoardCommand, Invocation, PmCommand};
use config_cli::ConfigCommand;
use pm_core::conf_keys::{key_registry_json, render_key_table};
use pm_core::engine_pin::EngineIdentity;
use pm_core::engine_place_rules::{record_action, CommandBranch, RecordAction};
use pm_core::exit::{Exit, PmError};
use pm_core::session_rules::{command_access, CommandAccess};
use pm_infra::bridge::{bridge_pending_line, v1_engine_present};
use pm_infra::clock::Clock;
use pm_infra::ctx::Ctx;
use pm_infra::doc_page_store::{module_docs, ModuleDocs};
use pm_infra::engine_pin_store::{record_check, record_refusal};
use pm_infra::env::Env;
use pm_infra::exit_report::run_guarded;
use pm_infra::git::{CachingGit, GitRunner, RealGit};
use pm_infra::guard::command_refusal;
use pm_infra::home_lookup::{find_root, locate_root};
use pm_infra::out::Out;
use pm_infra::paths::home_at;
use pm_infra::session_next::outside_lines;
use pm_infra::session_store::{caller, session_home, sessions_in_env};
use pm_pycompat::pyjson::{dumps, JsonLayout};
use std::ffi::OsString;
use std::io::BufRead;
use std::path::Path;
use std::process::ExitCode;

/// 이 실행 파일의 정체 — 판은 `pm_core::ENGINE_REV`, 커밋은 빌드 때 `git rev-parse HEAD`(`build.rs`).
pub fn engine_identity() -> EngineIdentity {
    EngineIdentity { version: pm_core::ENGINE_REV.to_string(), commit: env!("PM_BUILD_COMMIT").to_string() }
}

/// 홈을 찾은 뒤 만든 실제 git 실행기를 감싸는 함수(실행 파일은 그대로, 드라이버는 시간 초과 꾸밈).
pub type WrapGit<'w> = dyn for<'a> Fn(RealGit<'a>) -> Box<dyn GitRunner + 'a> + 'w;

/// 표준 입력 — 인자 없는 `pm config` 의 콘솔이 읽는다. `terminal` 은 표준 입력이 단말인가다(표준 출력은 `Out` 이 안다).
pub struct Input {
    reader: Box<dyn BufRead>,
    terminal: bool,
}

impl Input {
    pub fn new(reader: Box<dyn BufRead>, terminal: bool) -> Input {
        Input { reader, terminal }
    }

    /// 단말이 아닌 빈 입력(명령 드라이버·시험).
    pub fn closed() -> Input {
        Input::new(Box::new(std::io::empty()), false)
    }
}

/// 실행 파일과 명령 드라이버의 진입. 종료 코드는 0·1·2·3·4·130 이고 패닉은 1 이다.
pub fn main_with(argv: Vec<OsString>, cwd: &Path, env: &Env, out: &Out, input: Input, clock: &dyn Clock, wrap_git: &WrapGit) -> ExitCode {
    // 올바르지 않은 실행 파일을 띄우면 오류 창 없이 바로 띄우기 실패로 돌아오게 한다(첫 띄우기 전, 자식이 물려받는다).
    #[cfg(windows)]
    pm_infra::windows_system::fail_fast_error_mode();
    #[cfg(windows)]
    pm_infra::windows_system::keep_std_handles_from_children();
    ExitCode::from(run_guarded(out, || run(argv, cwd, env, out, input, clock, wrap_git)))
}

fn run(argv: Vec<OsString>, cwd: &Path, env: &Env, out: &Out, mut input: Input, clock: &dyn Clock, wrap_git: &WrapGit) -> Result<Exit, PmError> {
    let Invocation { home, command } = match cli::parse(argv.iter().cloned()) {
        Ok(invocation) => invocation,
        Err(error) => return Ok(report_parse_error(&error, out)),
    };
    refuse_for_role(&command, &argv, home.as_deref(), cwd, env)?;
    // 하위 명령이 빠진 `pm config`·그룹 도움말은 홈을 찾지 않는다(어느 폴더에서나 도움말이다).
    if let PmCommand::Help { text, exit } = &command {
        for line in text.lines() {
            out.line(line);
        }
        return Ok(*exit);
    }
    // 인자 없는 `pm config` — 표준 입력·출력이 모두 단말이 아니면 도움말과 1(홈을 찾기 전, Python `_stdin_is_tty`). 단말이면 홈 찾기·판
    // 고정 확인 뒤 콘솔.
    if let PmCommand::ConfigBare { help } = &command {
        if !(input.terminal && out.out_terminal()) {
            for line in help.lines() {
                out.line(line);
            }
            return Ok(Exit::Rejected);
        }
    }
    // 키 표는 엔진에 박힌 값이라 어느 폴더에서나 돈다. 모듈의 줄이 드는 JSON 만 홈을 찾는다.
    if let PmCommand::LocalConf { json } = &command {
        local_conf(cwd, home.as_deref(), out, *json)?;
        return Ok(Exit::Success);
    }
    // 설치는 홈을 찾지 않는다(대상이 홈이 된다). 뿌리 `--home` 은 받고 쓰지 않는다.
    if let PmCommand::Import(args) = &command {
        return import_cmd::run(args, cwd, env, out, clock, wrap_git);
    }
    // 데스크톱 앱은 이 pm 옆에 두고 띄운다. 홈을 찾지 않는다. 뿌리 `--home` 은 받고 쓰지 않는다.
    if let PmCommand::Desktop = &command {
        return desktop::run(cwd, env, out);
    }
    // 하네스 훅은 진입마다 실패 경계가 달라 홈 찾기부터 그 경계 안에서 돈다(`hook::run_harness`).
    if let PmCommand::Hook(hook_git::HookCommand::Harness(hook)) = &command {
        return hook::run_harness(hook, home.as_deref(), cwd, env, out, clock);
    }
    // 갱신은 프로젝트 밖에서도 돈다(이 PC 의 pm 만 올린다). `--finish`·`--changes` 는 홈이 있어야 한다.
    if let PmCommand::Update(options) | PmCommand::Config(ConfigCommand::Update(options)) = &command {
        return update_command(options, home.as_deref(), cwd, env, out, clock, wrap_git);
    }
    if matches!(command, PmCommand::Session(session_cmd::SessionCommand::Next)) && home.is_none() && find_root(cwd, None)?.is_none() {
        outside_lines().iter().for_each(|line| out.line(line));
        return Ok(Exit::Success);
    }
    let root = locate_root(cwd, home.as_deref())?;
    let home = if reads_owner_home(&command) { session_home(&root)? } else { home_at(&root, None, None)? };
    // 가드·소유 홈 해석이 먼저다(가드 글이 기록 글보다 이긴다). 맞춘 판 기록은 명령이 기록을 읽고 쓰는 홈에서 본다.
    let pinned = match dispatch::pin_home(&command, &home, out)? {
        dispatch::PinHome::Stop(exit) => return Ok(exit),
        dispatch::PinHome::At(pinned) => pinned,
    };
    // git 은 홈을 찾은 뒤 한 번 찾는다. 읽기 조회의 답은 이 프로세스 안에서 다시 쓴다.
    let runner = wrap_git(RealGit::new(env)?);
    if let Some(exit) = apply_branch(&command, &home, &pinned, cwd, env, out, clock, runner.as_ref())? {
        return Ok(exit);
    }
    let git = CachingGit::new(runner.as_ref());
    let ctx = Ctx { home, cwd, env, git: &git, out, clock };
    // 이름 잠금은 명령이 끝날 때까지 쥔다.
    let (command, _names) = match old_names::enter(&ctx, &argv, command)? {
        Ok(entered) => entered,
        Err(exit) => return Ok(exit),
    };
    let command = match command {
        PmCommand::Board(command) => command,
        PmCommand::Config(command) => return config_cmd::run_config(&ctx, &command),
        PmCommand::Worktree(command) => return config_cmd::run_worktree(&ctx, &command),
        PmCommand::Bootstrap(args) => return bootstrap::run(&ctx, &args),
        PmCommand::Handoff(args) => return handoff::run_handoff_cmd(&ctx, &args),
        PmCommand::Hook(command) => return hook_git::cmd_hook(&ctx, &command),
        PmCommand::Delegate(command) => return delegate::run_delegate(&ctx, &command),
        PmCommand::Log(command) => return log::run_log(&ctx, &command),
        PmCommand::Adr(command) => return adr::run_adr(&ctx, &command),
        PmCommand::Spike(command) => return spike::run_spike(&ctx, &command),
        PmCommand::Domain(command) => return domain::run_domain(&ctx, &command),
        PmCommand::AdditionalReviewer(args) => return additional_reviewer::cmd_additional_reviewer(&ctx, &args),
        PmCommand::Session(command) => return session_cmd::run(&ctx, &command),
        PmCommand::Release(command) => return release_cmd::run(&ctx, &command),
        PmCommand::Finish(args) => return ticket_finish::run_finish(&ctx, &args),
        PmCommand::ConfigBare { .. } => return config_console::run_console(&ctx, input.reader.as_mut(), &config_console::CommandActions),
        PmCommand::CleanTmp(paths) => return clean_tmp::run(&ctx, &paths),
        PmCommand::Help { .. } | PmCommand::LocalConf { .. } | PmCommand::Import(_) | PmCommand::Update(_) | PmCommand::Desktop => {
            unreachable!("홈을 찾기 전에 끝났다")
        }
    };
    match &command {
        BoardCommand::List(args) => board::cmd_list(&ctx, args),
        BoardCommand::Show(args) => board::cmd_show(&ctx, args),
        BoardCommand::TierSignals(args) => board_round::cmd_tier_signals(&ctx, args),
        BoardCommand::Claim(args) => board_ticket::cmd_claim(&ctx, args),
        BoardCommand::Complete(args) => board_ticket::cmd_complete(&ctx, args),
        BoardCommand::Discard(args) => board_ticket::cmd_discard(&ctx, args),
        BoardCommand::Reopen(args) => board_ticket::cmd_reopen(&ctx, args),
        BoardCommand::Block(args) => board_ticket::cmd_block(&ctx, args),
        BoardCommand::Unclaim(args) => board_ticket::cmd_unclaim(&ctx, args),
        BoardCommand::Unblock(args) => board_ticket::cmd_unblock(&ctx, args),
        BoardCommand::Tier(args) => board_round::cmd_tier(&ctx, args),
        BoardCommand::New(args) => board_new::cmd_new(&ctx, args),
        BoardCommand::Promote(args) => board_new::cmd_promote(&ctx, args),
        BoardCommand::PromoteScope(args) => board_new::cmd_promote_scope(&ctx, args),
        BoardCommand::Idea(command) => board_idea::cmd_idea(&ctx, command),
        BoardCommand::Reid(args) => board_prefix::cmd_reid(&ctx, args),
        BoardCommand::Prefix(command) => board_prefix::cmd_prefix(&ctx, command),
        BoardCommand::Lint(args) => board_lint::cmd_lint(&ctx, args),
        BoardCommand::Refresh => board_lint::cmd_refresh(&ctx),
        BoardCommand::Init(args) => board_init::board_init(&ctx, args, false),
        BoardCommand::Cluster(command) => board_cluster::cmd_cluster(&ctx, command),
        BoardCommand::Review(command) => board_review::run(&ctx, command),
        BoardCommand::SectionAdd(args) => board_round::cmd_section_add(&ctx, args),
        BoardCommand::Regression(args) => board_regression::cmd_regression(&ctx, args),
        BoardCommand::LiveTest(args) => board_live_test::cmd_live_test(&ctx, args),
        BoardCommand::VerifiedAtRepin(args) => board_repin::cmd_verified_at_repin(&ctx, args),
    }
}

/// 슬롯에 `.project_manager` 가 있는 저장소에서 불러도 처음부터 PM 홈의 기록을 쓰는 명령. 판정의 양식과 목록은 티켓에 붙이는 글이라 다른 board
/// 읽기처럼 첫 줄에 대상 저장소를 적지 않는다.
fn reads_owner_home(command: &PmCommand) -> bool {
    match command {
        PmCommand::Session(_) | PmCommand::Release(_) | PmCommand::Log(log::LogCommand::Material { .. }) => true,
        PmCommand::Board(BoardCommand::Regression(_) | BoardCommand::LiveTest(_)) => true,
        PmCommand::Board(BoardCommand::Review(command)) => !matches!(command, board_review::ReviewCommand::Resolve { .. }),
        _ => false,
    }
}

/// 역할 세션이 부를 수 없는 명령이면 거절한다. 훅이 없어도 `pm` 이 스스로 지키는 자리다. 하네스와 git 이 부르는 훅은 그 환경에도 세션
/// 번호가 있어 보지 않는다. 등록된 세션을 찾을 때만 홈을 찾으므로 홈 없이 도는 명령은 그대로다.
fn refuse_for_role(command: &PmCommand, argv: &[OsString], home: Option<&Path>, cwd: &Path, env: &Env) -> Result<(), PmError> {
    if command.branch() == CommandBranch::Hook || sessions_in_env(env)?.is_empty() {
        return Ok(());
    }
    let args: Vec<String> = argv.iter().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    if command_access(&args) == CommandAccess::Allowed {
        return Ok(());
    }
    let Some(root) = find_root(cwd, home)? else { return Ok(()) };
    match caller(&session_home(&root)?, env)?.and_then(|row| command_refusal(&row, &args)) {
        Some(text) => Err(PmError::Reject(text)),
        None => Ok(()),
    }
}

/// 명령 갈래와 맞춘 판 기록 상태로 할 일(표 S1-1). 맞춤 갈래는 기록이 같으면 그대로, 옛 판이면 자동 맞추기(끝나지 않으면 그 종료 코드),
/// 새 판·없음·깨짐이면 멈춤. 맞춤 갈래가 본 명령으로 가기 전에 다리가 비워 둔 진입 스크립트를 지운다(N4). 다리 중간 홈은 자동 맞추기를
/// 하지 않는다(PM-9). 그대로 갈래는 기록을 보지 않는다(`config status` 는 스스로 보고한다). 훅 갈래는 경고만 낸다. 기록이 없는 코드
/// 작업 폴더는 소유 홈으로 안내한다(F-004, 맞춤·그대로 갈래).
#[allow(clippy::too_many_arguments)]
fn apply_branch(
    command: &PmCommand,
    home: &pm_core::home::Home,
    pinned: &Path,
    cwd: &Path,
    env: &Env,
    out: &Out,
    clock: &dyn Clock,
    runner: &dyn GitRunner,
) -> Result<Option<Exit>, PmError> {
    let branch = command.branch();
    if branch == CommandBranch::Hook {
        dispatch::warn_pin(command, pinned, out)?;
        return Ok(None);
    }
    dispatch::refuse_pinless_slot(home, pinned)?;
    if branch == CommandBranch::Plain {
        return Ok(None);
    }
    let running = engine_identity();
    let check = record_check(pinned, &running)?;
    let stopped = match record_action(branch, check.view()) {
        RecordAction::Run => None,
        RecordAction::Stop => return Err(PmError::Reject(record_refusal(pinned, &check, &running).expect("멈추는 상태는 거절 글이 있다"))),
        RecordAction::SyncThenRun if v1_engine_present(pinned)? => return Err(PmError::Reject(bridge_pending_line())),
        RecordAction::SyncThenRun => auto_sync::run(pinned, cwd, env, out, clock, runner, &running)?,
        RecordAction::WarnThenRun => unreachable!("맞춤 갈래는 경고 갈래가 없다"),
    };
    match stopped {
        Some(exit) => Ok(Some(exit)),
        None => auto_sync::remove_entry_stubs(pinned, cwd, env, out, clock, runner),
    }
}

/// `pm update`·`pm config update` — 홈을 찾으면(`--home` 또는 위로 찾기) 그 프로젝트에서, 못 찾으면 이 PC 의 pm 만 올린다. `--finish`·
/// `--changes` 는 홈이 있어야 한다(없으면 거절). 기록이 없는 코드 작업 폴더는 소유 홈으로 안내한다.
fn update_command(
    options: &pm_infra::engine_update::EngineUpdateOptions,
    home_arg: Option<&Path>,
    cwd: &Path,
    env: &Env,
    out: &Out,
    clock: &dyn Clock,
    wrap_git: &WrapGit,
) -> Result<Exit, PmError> {
    let root = if options.finish || options.changes { Some(locate_root(cwd, home_arg)?) } else { find_root(cwd, home_arg)? };
    let runner = wrap_git(RealGit::new(env)?);
    let git = CachingGit::new(runner.as_ref());
    let Some(root) = root else {
        return update::run_outside(env, cwd, out, &git, options);
    };
    let home = home_at(&root, None, None)?;
    let command = PmCommand::Update(options.clone());
    let pinned = match dispatch::pin_home(&command, &home, out)? {
        dispatch::PinHome::Stop(exit) => return Ok(exit),
        dispatch::PinHome::At(pinned) => pinned,
    };
    dispatch::refuse_pinless_slot(&home, &pinned)?;
    let ctx = Ctx { home, cwd, env, git: &git, out, clock };
    update::run(&ctx, options)
}

/// `pm local-conf --keys [--json]` — 사람 표(끝 줄바꿈 하나) 또는 기계 JSON 한 줄(언제나 UTF-8). JSON 에는 그 홈의 모듈마다의 줄이 든다. 홈
/// 밖이면 모듈의 줄이 없다.
fn local_conf(cwd: &Path, home: Option<&Path>, out: &Out, json: bool) -> Result<(), PmError> {
    if !json {
        render_key_table().split('\n').for_each(|line| out.line(line));
        return Ok(());
    }
    let found = match find_root(cwd, home)? {
        Some(root) => module_docs(&session_home(&root)?)?,
        None => ModuleDocs::default(),
    };
    let mut modules: Vec<String> = Vec::new();
    // 설정의 키에는 저장소가 없다. 두 저장소의 같은 이름은 한 줄이다.
    for doc in found.docs.into_iter().filter(|doc| !doc.qa) {
        if !modules.contains(&doc.name) {
            modules.push(doc.name);
        }
    }
    let unread: Vec<String> = found.unread.iter().map(ToString::to_string).collect();
    out.machine_line(&dumps(&key_registry_json(&modules, &unread), JsonLayout::OneLine));
    Ok(())
}

/// clap 의 해석 오류는 표준 오류에, 도움말은 표준 출력에 줄 단위로 쓴다.
pub(crate) fn report_parse_error(error: &clap::Error, out: &Out) -> Exit {
    let rendered = error.render().to_string();
    for line in rendered.lines() {
        if error.use_stderr() {
            out.err_line(line);
        } else {
            out.line(line);
        }
    }
    match error.exit_code() {
        0 => Exit::Success,
        _ => Exit::UsageError,
    }
}
