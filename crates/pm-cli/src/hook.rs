//! `pm hook claude|codex|opencode|agy …` — 하네스 훅 진입의 명령, 출력 바이트, 실패 경계 (Python 어댑터
//! `.claude/pm_orch_claude.py`·`ctx_stop_hook.py`·`ctx_statusline.py` 의 `main`, `.codex/pm_orch_codex.py` 의 `run_hook_dispatch`·
//! `dispatch_hook`, `delegate_channel_guard.py decide`).
//!
//! 몸통은 `pm_infra::hook_entry` 이고 판정은 R7-02~R7-04 함수다. 이 모듈은 진입마다 실패 경계를 정한다.
//! - Claude 가드(`git-check`, `delegate-channel`): 프로세스가 뜬 뒤의 어떤 실패(표준 입력, 홈 찾기, git 실행기, 입력, 판정, 출력
//!   쓰기, 패닉)도 표준 출력 0바이트, 종료 코드 2, 표준 오류에 판정 실패 글 한 줄이다(I-1). 응답은 끝에서 한 번 쓴다.
//! - Claude `ctx`·`statusline`: 실패는 엔진 오류 1(막지 않음, I-3).
//! - OpenCode: 글이 있으면 그 글과 줄바꿈, 없으면 0바이트이고 종료 코드는 0 이다. 판정하지 못하면 1 이고 플러그인이 도구 호출과 입력을 막는다.
//! - Claude `stop`: 깨울 편지가 오면 깨우는 줄을 표준 오류에 쓰고 2(턴 뒤에서 도는 훅의 2 는 그 글로 세션을 깨운다), 기다릴 것이 없으면 0,
//!   실패는 엔진 오류 1.
//! - agy `pre-tool`·`pre-invocation`: 언제나 0 과 압축 ASCII JSON 한 줄. agy 는 실패한 훅을 없는 것으로 보고 도구를 실행하므로 판정 실패도 거부
//!   답으로 낸다. `statusline` 은 언제나 0 과 한 줄이다. `stop` 은 0 과 한 줄이고, 실패는 엔진 오류 1 이다(agy 가 턴을 그대로 끝낸다).
//! - Codex: 이벤트 인자가 있으면 언제나 0 과 압축 ASCII JSON 한 줄(I-2). 작업 스레드가 표준 입력 읽기부터 기능 차례 실행까지 맡고,
//!   주 스레드는 12초까지 기다린 뒤 끝난 기능의 답과 돌던 기능의 실패 응답을 합쳐 낸다(감시 스레드, 멈춘 작업 스레드는 기다리지 않는다).

use crate::cli::value;
use clap::{ArgMatches, Command};
use pm_core::agy_hook_rules::{
    agy_allow, agy_call, agy_continue, agy_deny, agy_say, agy_stop, agy_turn, say_failure_text, AGY_PRE_INVOCATION, AGY_PRE_TOOL, AGY_STATUSLINE, AGY_STOP,
};
use pm_core::ctx_recovery::inflight_safe_text;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::hook_rules::{
    blocks_the_call, claude_combine_outputs, claude_system_message, codex_features_document, codex_is_subagent, feature_route, hook_failure_envelope, hook_refusal_text,
    hook_session, merge_hook_envelopes, model_text_field, no_verdict_text, statusline_failure, statusline_with_notice, system_message_envelope, FeatureKind, Route,
    CLAUDE_CTX, CLAUDE_DELEGATE_CHANNEL, CLAUDE_GIT_CHECK, CLAUDE_HOOK_NAMES, CLAUDE_STATUSLINE, CLAUDE_STOP, CODEX_ENTRYPOINT_EVENTS,
    CODEX_FEATURES, CODEX_FEATURES_COMMAND, DISPATCH_TIMEOUT_DETAIL, HOOK_BUDGET_SECS, OPENCODE_HOOK_NAMES, OPENCODE_TOOL, PIN_DRIFT_STATUSLINE, POST_COMPACT, PRE_COMPACT, PRE_TOOL_USE,
    USER_PROMPT_SUBMIT,
};
use pm_infra::clock::{Clock, SystemClock};
use pm_infra::ctx::Ctx;
use pm_infra::ctx_hooks::{claim_notice, NoticeClaim};
use pm_infra::delegate_channel_hook::{decide_agent_input, hook_cwd_is_absolute};
use pm_infra::env::Env;
use pm_infra::engine_pin_store::hook_record_warning;
use pm_infra::exit_report::{catch_guarded, PanicText};
use pm_infra::fs::FsError;
use pm_infra::git::{CachingGit, RealGit};
use pm_infra::home_lookup::locate_root;
use pm_infra::hook_agy::{agy_pre_invocation, agy_pre_tool, agy_statusline, agy_turn_end};
use pm_infra::hook_entry::{
    claude_ctx, claude_delegate_channel, claude_git_check, claude_statusline, claude_stop, codex_feature_answer, failure_parts, parse_hook_payload,
    read_claude_payload,
};
use pm_infra::hook_opencode::opencode_hook;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_infra::process::InterruptGuard;
use pm_infra::session_wake::HarnessWatch;
use pm_pycompat::pyjson::{dumps, dumps_ascii, JValue, JsonLayout};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::Duration;

const CLAUDE: &str = "claude";
const CODEX: &str = "codex";
const OPENCODE: &str = "opencode";
const AGY: &str = "agy";
const DELEGATE_CHANNEL: &str = "delegate-channel";
/// OpenCode 위임 채널 판정의 자기 하네스.
const OPENCODE_HARNESS: &str = "opencode";
/// 패닉의 실패 종류.
const PANIC_KIND: &str = "패닉";
const RELATIVE_CWD: &str = "[중단] --cwd 는 절대경로여야 한다";
const UNKNOWN_EVENT_DETAIL: &str = "이 디스패처 버전에 없는 진입점 이벤트";
const WORKER_GONE_DETAIL: &str = "작업 스레드가 답 없이 끝났다";

/// `pm hook` 의 하네스 갈래.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessHook {
    /// `pm hook claude <이름>` — 이름은 값 목록이 아닌 글로 받는다(다섯 밖은 거절 1, I-3).
    Claude { name: String },
    /// `pm hook agy <이름>` — 이름은 글로 받는다. 모르는 이름은 거부 답이다.
    Agy { name: String },
    /// `pm hook codex <이벤트>` — 이벤트는 아무 글이나 받는다(여섯 밖은 실패 응답 하나). `features` 는 기능 표.
    Codex { event: String },
    /// `pm hook opencode <이름>` — 플러그인이 훅의 값을 표준 입력의 JSON 으로 준다.
    Opencode { name: String },
    /// `pm hook opencode delegate-channel --role R --cwd C [--tier T]`.
    OpencodeDelegateChannel { role: String, cwd: String, tier: Option<String> },
}

/// `hook` 아래 하네스 하위 명령.
pub fn harness_subcommands() -> Vec<Command> {
    vec![
        Command::new(CLAUDE)
            .about("Claude Code 의 훅. 표준 입력으로 훅의 JSON 을 받는다.")
            .arg(value("name").value_name("이름").required(true).help("하네스 설정 파일에 적힌 훅 이름")),
        Command::new(AGY)
            .about("agy 의 훅과 상태줄. 표준 입력으로 훅의 JSON 을 받는다.")
            .arg(value("name").value_name("이름").required(true).help("하네스 설정 파일에 적힌 훅 이름")),
        Command::new(CODEX)
            .about("Codex 의 훅. 표준 입력으로 훅의 JSON 을 받는다. `features` 는 등록한 기능을 보인다.")
            .arg(value("event").value_name("이벤트").required(true).help("하네스가 알리는 이벤트 이름이나 features")),
        Command::new(OPENCODE)
            .about("OpenCode 플러그인이 부른다.")
            .disable_help_subcommand(true)
            .subcommand_required(true)
            .subcommands(OPENCODE_HOOK_NAMES.map(|name| Command::new(name).hide(true)))
            .subcommand(
                Command::new(DELEGATE_CHANNEL)
                    .about("서브에이전트 위임 채널 판정 한 줄.")
                    .arg(value("role").long("role").required(true))
                    .arg(value("cwd").long("cwd").required(true))
                    .arg(value("tier").long("tier")),
            ),
    ]
}

/// 해석 결과를 갈래로.
pub fn parse_harness(group: &str, matches: &ArgMatches) -> HarnessHook {
    let text = |m: &ArgMatches, id: &str| m.get_one::<String>(id).cloned();
    match group {
        CLAUDE => HarnessHook::Claude { name: text(matches, "name").expect("필수 인자") },
        AGY => HarnessHook::Agy { name: text(matches, "name").expect("필수 인자") },
        CODEX => HarnessHook::Codex { event: text(matches, "event").expect("필수 인자") },
        OPENCODE => {
            let (name, m) = matches.subcommand().expect("opencode 의 하위 명령은 필수");
            if name != DELEGATE_CHANNEL {
                return HarnessHook::Opencode { name: name.to_string() };
            }
            HarnessHook::OpencodeDelegateChannel {
                role: text(m, "role").expect("필수 인자"),
                cwd: text(m, "cwd").expect("필수 인자"),
                tier: text(m, "tier"),
            }
        }
        other => unreachable!("정의하지 않은 hook 갈래: {other}"),
    }
}

/// 표준 입력 바이트 전부. 닫힌 표준 입력은 빈 입력이다.
fn read_stdin() -> Result<Vec<u8>, EngineError> {
    let mut input = Vec::new();
    std::io::stdin().lock().read_to_end(&mut input).map_err(|error| EngineError::from(FsError::Io { error, path: None, path2: None }))?;
    Ok(input)
}

/// 홈을 찾고(`--home` 이 PM 홈이 아니면 거절) git 실행기와 실행 맥락을 세워 `body` 를 돌린다.
fn with_ctx<T>(home: Option<&Path>, cwd: &Path, env: &Env, out: &Out, clock: &dyn Clock, body: impl FnOnce(&Ctx) -> Result<T, PmError>) -> Result<T, PmError> {
    let root = locate_root(cwd, home)?;
    let runner = RealGit::new(env)?;
    let git = CachingGit::new(&runner);
    let ctx = Ctx { home: home_at(&root, None, None)?, cwd, env, git: &git, out, clock };
    body(&ctx)
}

/// 하네스 훅 진입. 홈 찾기부터 진입마다의 실패 경계 안에서 돈다.
pub fn run_harness(hook: &HarnessHook, home: Option<&Path>, cwd: &Path, env: &Env, out: &Out, clock: &dyn Clock) -> Result<Exit, PmError> {
    match hook {
        HarnessHook::Claude { name } => match name.as_str() {
            CLAUDE_GIT_CHECK => Ok(claude_guard(CLAUDE_GIT_CHECK, false, out, || {
                let raw = read_stdin()?;
                with_ctx(home, cwd, env, out, clock, |ctx| {
                    let payload = read_claude_payload(&raw)?;
                    let verdict = claude_git_check(ctx, &payload)?;
                    Ok(claude_combine_outputs(verdict, pin_warning_once(ctx, hook_session(&payload))?.map(|warning| claude_system_message(&warning))))
                })
            })),
            CLAUDE_DELEGATE_CHANNEL => Ok(claude_guard(CLAUDE_DELEGATE_CHANNEL, true, out, || {
                let raw = read_stdin()?;
                with_ctx(home, cwd, env, out, clock, |ctx| claude_delegate_channel(ctx, &raw))
            })),
            CLAUDE_CTX => {
                let payload = read_claude_payload(&read_stdin()?)?;
                let outcome = with_ctx(home, cwd, env, out, clock, |ctx| claude_ctx(ctx, &payload))?;
                for line in &outcome.stderr {
                    out.err_line(line);
                }
                if let Some(output) = outcome.output {
                    out.machine_text(&dumps_ascii(&output, JsonLayout::OneLine));
                }
                Ok(Exit::Success)
            }
            CLAUDE_STATUSLINE => {
                let payload = read_claude_payload(&read_stdin()?)?;
                out.machine_text(&with_ctx(home, cwd, env, out, clock, |ctx| {
                    let line = claude_statusline(ctx, &payload)?;
                    Ok(match hook_record_warning(&ctx.home.root, &crate::engine_identity())? {
                        Some(_) => statusline_with_notice(&line, PIN_DRIFT_STATUSLINE),
                        None => line,
                    })
                })?);
                Ok(Exit::Success)
            }
            CLAUDE_STOP => {
                let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
                let harness = HarnessWatch::new();
                let payload = read_claude_payload(&read_stdin()?)?;
                let wake = with_ctx(home, cwd, env, out, clock, |ctx| claude_stop(ctx, &payload, &|| harness.gone(), &|| guard.interrupted()))?;
                Ok(match wake {
                    _ if guard.interrupted() => Exit::Interrupted,
                    Some(line) => {
                        out.err_line(&line);
                        Exit::UsageError
                    }
                    None => Exit::Success,
                })
            }
            other => Err(PmError::Reject(format!("[중단] 모르는 Claude 훅 이름: {} ({})", inflight_safe_text(other), CLAUDE_HOOK_NAMES.join("·")))),
        },
        HarnessHook::Agy { name } if name == AGY_STATUSLINE => {
            let line = catch_guarded(|| agy_statusline(home, cwd, &read_payload()?));
            Ok(agy_statusline_exit(out, match line {
                Ok(Ok(line)) => line,
                Ok(Err(error)) => statusline_failure(&error_detail(&error)),
                Err(panic) => statusline_failure(&panic_detail(panic)),
            }))
        }
        HarnessHook::Agy { name } if name == AGY_STOP => {
            let payload = read_payload()?;
            let more = with_ctx(home, cwd, env, out, clock, |ctx| agy_turn_end(ctx, &payload))?;
            out.machine_line(&dumps_ascii(&more.map_or(JValue::Obj(Vec::new()), |reason| agy_continue(&reason)), JsonLayout::Compact));
            Ok(Exit::Success)
        }
        HarnessHook::Agy { name } => {
            let work = agy_work(name.clone(), home.map(Path::to_path_buf), cwd.to_path_buf(), Env::from_pairs(env.iter()));
            let answer = run_with_budget(Duration::from_secs(HOOK_BUDGET_SECS), work, |shared, detail| agy_failed(name, shared, detail));
            out.machine_line(&dumps_ascii(&answer, JsonLayout::Compact));
            Ok(final_exit(out, Exit::Success))
        }
        HarnessHook::Codex { event } => {
            if event == CODEX_FEATURES_COMMAND {
                out.machine_line(&dumps(&codex_features_document(), JsonLayout::Indent2));
                return Ok(final_exit(out, Exit::Success));
            }
            let budget = Duration::from_secs(HOOK_BUDGET_SECS);
            let work = codex_work(event.clone(), home.map(Path::to_path_buf), cwd.to_path_buf(), Env::from_pairs(env.iter()));
            let answer = run_with_budget(budget, work, |shared, detail| partial_envelope(event, shared, detail));
            out.machine_line(&dumps_ascii(&answer, JsonLayout::Compact));
            // Codex 진입은 언제나 0 과 표준 오류 0바이트다(I-2). 응답을 쓰지 못한 실패를 알릴 길이 없다.
            Ok(final_exit(out, Exit::Success))
        }
        HarnessHook::Opencode { name } => {
            let payload = parse_hook_payload(&read_stdin()?).map_err(|reason| EngineError::new("훅 입력", reason))?;
            let text = with_ctx(home, cwd, env, out, clock, |ctx| {
                let judged_here = name == OPENCODE_TOOL && payload.get("root_id") == payload.get("session_id");
                let warning = if judged_here { pin_warning_once(ctx, hook_session(&payload))? } else { None };
                opencode_hook(ctx, name, &payload, warning)
            })?;
            if let Some(text) = text {
                out.machine_line(&text);
            }
            Ok(Exit::Success)
        }
        HarnessHook::OpencodeDelegateChannel { role, cwd: role_cwd, tier } => {
            if !role_cwd.is_empty() && !hook_cwd_is_absolute(role_cwd) {
                return Err(PmError::Reject(RELATIVE_CWD.into()));
            }
            let given = (!role_cwd.is_empty()).then_some(role_cwd.as_str());
            let decision = with_ctx(home, cwd, env, out, clock, |ctx| Ok(decide_agent_input(&ctx.home, role, OPENCODE_HARNESS, tier.as_deref(), given, ctx.env)?))?;
            out.machine_line(&dumps(&decision.to_json(), JsonLayout::Compact));
            Ok(Exit::Success)
        }
    }
}

/// 맞춘 판 기록이 새 판·없음·깨짐인 홈의 경고를 이 세션에서 처음 낼 때만 돌려준다(같음·옛 판이거나 이미 냈으면 None, 1회 기록을
/// 쓸 수 없으면 낸다). 기록 읽기의 OS 오류는 그 진입의 실패 경계로 올린다(T-1162).
fn pin_warning_once(ctx: &Ctx, session: &str) -> Result<Option<String>, PmError> {
    let Some(warning) = hook_record_warning(&ctx.home.root, &crate::engine_identity())? else { return Ok(None) };
    Ok((claim_notice(&ctx.home, session, &warning) != NoticeClaim::Seen).then_some(warning))
}

/// 하네스가 읽는 종료 코드를 진입이 정한다 — 출력기를 여기서 비우고, 쓰기 실패는 그 진입의 종료 코드를 바꾸지 않는다(I-1·I-2). 실패를
/// 꺼낸 스트림은 버림 상태라 바깥 `run_guarded` 의 마지막 비우기도 종료 코드를 바꾸지 않는다.
fn final_exit(out: &Out, exit: Exit) -> Exit {
    let _unreported_write_failure = out.finish();
    exit
}

fn panic_parts(panic: PanicText) -> (String, String) {
    (PANIC_KIND.to_string(), format!("{} ({})", panic.message, panic.location))
}

/// Claude 가드의 경계 — 응답(한 줄 기본, `newline` 이면 끝 줄바꿈)을 끝에서 한 번 쓰고, 어떤 실패도 판정 실패 글과 2 다.
fn claude_guard(guard: &str, newline: bool, out: &Out, judge: impl FnOnce() -> Result<Option<JValue>, PmError>) -> Exit {
    let failure = match catch_guarded(judge) {
        Ok(Ok(None)) => return Exit::Success,
        Ok(Ok(Some(output))) => {
            let text = dumps(&output, JsonLayout::OneLine);
            if newline {
                out.machine_line(&text);
            } else {
                out.machine_text(&text);
            }
            match out.finish() {
                Ok(()) => return Exit::Success,
                Err(error) => (error.kind, error.detail),
            }
        }
        Ok(Err(error)) => failure_parts(&error),
        Err(panic) => panic_parts(panic),
    };
    out.err_line(&no_verdict_text(guard, &failure.0, &failure.1));
    // 판정 실패 글마저 쓰지 못해도 막는 종료 코드 2 는 그대로다(1 은 Claude Code 가 막지 않는 오류로 읽는다).
    final_exit(out, Exit::UsageError)
}

// ── Codex 감시 스레드 ────────────────────────────────────────────────────

/// 작업 스레드의 진행 기록 — 돌고 있는 기능 id 와 끝난 기능의 답.
#[derive(Debug, Default)]
pub struct Progress {
    running: Option<&'static str>,
    answers: Vec<JValue>,
}

type Shared = Arc<Mutex<Progress>>;

fn locked(shared: &Shared) -> std::sync::MutexGuard<'_, Progress> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 기능 밖 실패의 주체. 이벤트는 하네스 설정이 준 인자라 줄 나눔·제어 문자를 글로 바꿔 넣는다.
fn dispatch_subject(event: &str) -> String {
    format!("dispatch:{}", model_text_field(event))
}

/// 진행 기록의 답과 돌던 주체(기능 id, 없으면 `dispatch:<이벤트>`)의 실패 응답을 합친다.
fn partial_envelope(event: &str, shared: &Shared, detail: &str) -> JValue {
    let progress = locked(shared);
    let subject = progress.running.map_or_else(|| dispatch_subject(event), str::to_string);
    let mut answers = progress.answers.clone();
    answers.push(hook_failure_envelope(event, &subject, detail));
    merge_hook_envelopes(&answers)
}

/// 작업을 다른 스레드에서 돌리고 `budget` 까지 기다린다. 넘기면 끝난 답과 돌던 주체의 실패 응답을 합쳐 돌려준다(멈춘 스레드는 두고
/// 간다 — 프로세스가 끝나면 함께 끝난다). 스레드를 띄우지 못하거나 답 없이 끝나도 실패 응답이다.
fn run_with_budget(
    budget: Duration,
    work: impl FnOnce(Shared) -> JValue + Send + 'static,
    failed: impl FnOnce(&Shared, &str) -> JValue,
) -> JValue {
    let shared: Shared = Arc::new(Mutex::new(Progress::default()));
    let (sender, receiver) = mpsc::channel();
    let worker_shared = Arc::clone(&shared);
    let spawned = std::thread::Builder::new().name("hook-dispatch".into()).spawn(move || {
        let answer = work(worker_shared);
        // 주 스레드가 이미 시간 초과로 떠났으면 받는 쪽이 없다 — 그 답은 쓰이지 않는다.
        let _unread_after_timeout = sender.send(answer);
    });
    if let Err(error) = spawned {
        return failed(&shared, &format!("OS 오류: {}", model_text_field(&error.to_string())));
    }
    match receiver.recv_timeout(budget) {
        Ok(answer) => answer,
        Err(mpsc::RecvTimeoutError::Timeout) => failed(&shared, DISPATCH_TIMEOUT_DETAIL),
        Err(mpsc::RecvTimeoutError::Disconnected) => failed(&shared, WORKER_GONE_DETAIL),
    }
}

// ── agy ──────────────────────────────────────────────────────────────────

/// 표준 입력의 JSON 객체.
fn read_payload() -> Result<JValue, PmError> {
    parse_hook_payload(&read_stdin()?).map_err(|detail| EngineError::new("값 오류", detail).into())
}

fn panic_detail(panic: PanicText) -> String {
    let (kind, detail) = panic_parts(panic);
    format!("{kind}: {}", model_text_field(&detail))
}

/// 상태줄 한 줄과 0. 0 이 아니면 agy 가 30번 뒤 이 명령을 끄고 까닭도 보이지 않는다.
fn agy_statusline_exit(out: &Out, line: String) -> Exit {
    out.machine_line(&line);
    final_exit(out, Exit::Success)
}

/// 진행 기록에 쌓인 글.
fn said(shared: &Shared) -> Vec<String> {
    locked(shared).answers.iter().filter_map(JValue::as_str).map(str::to_string).collect()
}

/// 답을 얻지 못했을 때 — `pre-invocation` 은 이미 정한 글 뒤에 까닭을 붙이고, 그 밖의 이름은 거부다.
fn agy_failed(name: &str, shared: &Shared, detail: &str) -> JValue {
    if name != AGY_PRE_INVOCATION {
        return agy_deny(&hook_refusal_text(&format!("agy {}", model_text_field(name)), detail));
    }
    let mut texts = said(shared);
    texts.push(say_failure_text(detail));
    agy_say(&texts)
}

/// agy 작업. 모델에 넣을 글은 정해지는 대로 진행 기록에 쌓아, 늦어져도 이미 꺼낸 글을 잃지 않는다.
fn agy_work(name: String, home: Option<PathBuf>, cwd: PathBuf, env: Env) -> impl FnOnce(Shared) -> JValue + Send + 'static {
    move |shared: Shared| {
        let body = || -> Result<JValue, PmError> {
            let payload = read_payload()?;
            let out = discarding_out();
            with_ctx(home.as_deref(), &cwd, &env, &out, &SystemClock, |ctx| match name.as_str() {
                AGY_PRE_TOOL => Ok(agy_pre_tool(ctx, &payload)?.map_or_else(agy_allow, |reason| agy_deny(&reason))),
                AGY_PRE_INVOCATION => {
                    let unreadable = |detail| EngineError::new("값 오류", detail);
                    let (call, turn) = (agy_call(&payload).map_err(unreadable)?, agy_turn(&payload).map_err(unreadable)?);
                    if turn.is_compaction() {
                        return Ok(agy_say(&[]));
                    }
                    let say = |text: String| locked(&shared).answers.push(JValue::Str(text));
                    match agy_pre_invocation(ctx, &payload, &call, &turn, &say) {
                        Ok(Some(stop)) => Ok(agy_stop(&stop)),
                        Ok(None) => {
                            if call.is_main() {
                                pin_warning_once(ctx, call.conversation)?.into_iter().for_each(&say);
                            }
                            Ok(agy_say(&said(&shared)))
                        }
                        // 같은 까닭은 대화마다 한 번만 넣는다. 넣은 글은 대화에 남는다.
                        Err(error) => {
                            let detail = error_detail(&error);
                            Ok(match claim_notice(&ctx.home, call.conversation, &detail) {
                                NoticeClaim::Seen => agy_say(&said(&shared)),
                                _ => agy_failed(&name, &shared, &detail),
                            })
                        }
                    }
                }
                _ => Err(PmError::Reject(UNKNOWN_EVENT_DETAIL.into())),
            })
        };
        match catch_guarded(body) {
            Ok(Ok(answer)) => answer,
            Ok(Err(error)) => agy_failed(&name, &shared, &error_detail(&error)),
            Err(panic) => agy_failed(&name, &shared, &panic_detail(panic)),
        }
    }
}

/// 출력을 버리는 출력기(기능 함수는 출력기에 쓰지 않는다).
fn discarding_out() -> Out {
    let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
    Out::new(sink(), sink())
}

fn error_detail(error: &PmError) -> String {
    let (kind, detail) = failure_parts(error);
    format!("{kind}: {}", model_text_field(&detail))
}

/// Codex 작업 — 표준 입력을 읽고, 이벤트의 기능을 판별식으로 골라 차례로 돌려 답을 합친다. 기능의 실패·패닉은 그 기능 id 를 주체로 한 실패
/// 응답이고, 기능 밖(표준 입력, 홈 찾기, git 실행기)의 실패는 `dispatch:<이벤트>` 주체다.
fn codex_work(event: String, home: Option<PathBuf>, cwd: PathBuf, env: Env) -> impl FnOnce(Shared) -> JValue + Send + 'static {
    move |shared: Shared| {
        let body = || -> JValue {
            let raw = match read_stdin() {
                Ok(raw) => raw,
                Err(error) => return hook_failure_envelope(&event, &dispatch_subject(&event), &error_detail(&error.into())),
            };
            if !CODEX_ENTRYPOINT_EVENTS.contains(&event.as_str()) {
                return hook_failure_envelope(&event, &dispatch_subject(&event), UNKNOWN_EVENT_DETAIL);
            }
            let parsed = parse_hook_payload(&raw);
            // 서브에이전트 압축은 부모와 같은 세션으로 온다 — 압축 이벤트에서는 아무 기능도 돌리지 않는다.
            if [PRE_COMPACT, POST_COMPACT].contains(&event.as_str()) && parsed.as_ref().is_ok_and(codex_is_subagent) {
                return JValue::Obj(Vec::new());
            }
            let empty = JValue::Obj(Vec::new());
            let payload = parsed.as_ref().unwrap_or(&empty);
            let out = discarding_out();
            let ran = with_ctx(home.as_deref(), &cwd, &env, &out, &SystemClock, |ctx| {
                // 판이 어긋난 홈의 경고는 사용자 글·도구 호출 이벤트에서 세션에 한 번, 기능 답 목록 맨 앞에 싣는다(T-1162).
                if [USER_PROMPT_SUBMIT, PRE_TOOL_USE].contains(&event.as_str()) {
                    if let Some(warning) = pin_warning_once(ctx, hook_session(payload))? {
                        locked(&shared).answers.push(system_message_envelope(&warning));
                    }
                }
                for feature in CODEX_FEATURES.iter().filter(|feature| feature.event == event) {
                    // 막힌 호출에서 담아 둔 글을 꺼내면 모델에 닿기 전에 사라진다.
                    if feature.kind == FeatureKind::SessionNote && locked(&shared).answers.iter().any(blocks_the_call) {
                        continue;
                    }
                    let answer = match feature_route(feature, parsed.as_ref().map_err(String::as_str)) {
                        Route::Skip => continue,
                        Route::Undecidable(detail) => hook_failure_envelope(&event, feature.id, &detail),
                        Route::Match => {
                            locked(&shared).running = Some(feature.id);
                            match catch_guarded(|| codex_feature_answer(ctx, feature, payload)) {
                                Ok(Ok(answer)) => answer,
                                Ok(Err(error)) => hook_failure_envelope(&event, feature.id, &error_detail(&error)),
                                Err(panic) => hook_failure_envelope(&event, feature.id, &panic_detail(panic)),
                            }
                        }
                    };
                    let mut progress = locked(&shared);
                    progress.answers.push(answer);
                    progress.running = None;
                }
                Ok(())
            });
            if let Err(error) = ran {
                return partial_envelope(&event, &shared, &error_detail(&error));
            }
            merge_hook_envelopes(&locked(&shared).answers)
        };
        match catch_guarded(body) {
            Ok(envelope) => envelope,
            Err(panic) => partial_envelope(&event, &shared, &panic_detail(panic)),
        }
    }
}

// ── 시작 전 실패 ─────────────────────────────────────────────────────────

/// 출력기를 세운 뒤 명령 해석보다 먼저 난 실패(현재 폴더를 얻지 못함 등)를 하네스 훅의 경계로 다룬다. Claude 가드는 판정 실패 글과 2,
/// Codex 이벤트는 실패 응답 한 줄과 0. 그 밖의 명령은 None(부르는 쪽이 엔진 오류로 끝낸다).
pub fn early_failure(argv: &[OsString], out: &Out, error: &EngineError) -> Option<u8> {
    let invocation = crate::cli::parse(argv.to_vec()).ok()?;
    let crate::cli::PmCommand::Hook(crate::hook_git::HookCommand::Harness(hook)) = invocation.command else { return None };
    let detail = format!("{}: {}", error.kind, error.detail);
    match hook {
        HarnessHook::Claude { name } if name == CLAUDE_GIT_CHECK || name == CLAUDE_DELEGATE_CHANNEL => {
            out.err_line(&no_verdict_text(&name, &error.kind, &error.detail));
            Some(final_exit(out, Exit::UsageError).code())
        }
        HarnessHook::Agy { name } if name == AGY_STATUSLINE => Some(agy_statusline_exit(out, statusline_failure(&detail)).code()),
        HarnessHook::Agy { name } if name != AGY_STOP => {
            let answer = agy_failed(&name, &Shared::default(), &model_text_field(&detail));
            out.machine_line(&dumps_ascii(&answer, JsonLayout::Compact));
            Some(final_exit(out, Exit::Success).code())
        }
        HarnessHook::Codex { event } if event != CODEX_FEATURES_COMMAND => {
            out.machine_line(&dumps_ascii(&hook_failure_envelope(&event, &dispatch_subject(&event), &model_text_field(&detail)), JsonLayout::Compact));
            Some(final_exit(out, Exit::Success).code())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    //! 감시 스레드는 예산을 주입해 본다 — 작업은 시험이 쥔 채널을 기다리게 하고(실제 자식 프로세스를 띄우지 않는다), 예산을 짧게 준다.
    use super::*;
    use pm_core::hook_rules::is_blocking_envelope;

    const SHORT: Duration = Duration::from_millis(50);
    const LONG: Duration = Duration::from_secs(30);

    fn codex_run(event: &str, budget: Duration, work: impl FnOnce(Shared) -> JValue + Send + 'static) -> JValue {
        run_with_budget(budget, work, |shared, detail| partial_envelope(event, shared, detail))
    }

    fn text(value: &JValue, key: &str) -> String {
        value.get(key).and_then(JValue::as_str).unwrap_or_default().to_string()
    }

    /// 돌던 기능이 예산을 넘기면 PreToolUse 는 그 기능 id 를 주체로 한 막는 응답이다(먼저 끝난 경고는 합쳐진다).
    #[test]
    fn budget_overrun_blocks_pretooluse_naming_the_running_feature() {
        let (release, wait) = mpsc::channel::<()>();
        let envelope = codex_run("PreToolUse", SHORT, move |shared| {
            locked(&shared).answers.push(pm_core::hook_rules::codex_git_check_envelope("warn", "앞 기능 경고"));
            locked(&shared).running = Some("git-check");
            let _released = wait.recv();
            JValue::Obj(Vec::new())
        });
        drop(release);
        assert!(is_blocking_envelope(&envelope), "{envelope:?}");
        let message = text(&envelope, "systemMessage");
        assert!(message.contains("(git-check 판정 불가: 시간 초과: 디스패처 예산 12초를 넘겼다)"), "{message}");
        assert!(message.contains("[git-check/warn] 앞 기능 경고"), "{message}");
    }

    /// 기능 밖(입력 읽기 등)에서 넘기면 주체는 `dispatch:<이벤트>`, 그 밖 이벤트는 막지 않는 경고다.
    #[test]
    fn budget_overrun_outside_features_warns_with_dispatch_subject() {
        let (release, wait) = mpsc::channel::<()>();
        let envelope = codex_run("PreCompact", SHORT, move |_| {
            let _released = wait.recv();
            JValue::Obj(Vec::new())
        });
        drop(release);
        assert!(!is_blocking_envelope(&envelope));
        assert_eq!(
            text(&envelope, "systemMessage"),
            "[hook-dispatch/warn] adapter-fallback: dispatch:PreCompact 판정 불가(시간 초과: 디스패처 예산 12초를 넘겼다) — 가드 없이 통과(fail-open)"
        );
    }

    /// 예산 안에 끝나면 작업의 답 그대로다.
    #[test]
    fn answer_within_budget_is_returned_as_is() {
        let envelope = codex_run("PreToolUse", LONG, |_| JValue::Obj(vec![("k".into(), JValue::Bool(true))]));
        assert_eq!(envelope, JValue::Obj(vec![("k".into(), JValue::Bool(true))]));
    }

    /// 작업이 답 없이 끝나면(보낼 쪽이 사라짐) 실패 응답이다.
    #[test]
    fn worker_without_answer_is_a_failure() {
        let envelope = codex_run("PreToolUse", LONG, |_| panic!("작업 패닉"));
        assert!(text(&envelope, "systemMessage").contains("작업 스레드가 답 없이 끝났다"), "{envelope:?}");
    }
}
