//! 자리 표시 치환과 자유서술 채우기 (Python `app/import_render.substitute_placeholders`, `app/import_fill.py`, `infra/install_source`
//! 의 대상 manifest 제외 읽기, R6-04).
//!
//! 치환·모델 토큰·자유서술 표시 채널은 이번 설치가 쓴 복사분만 성분 차례로 읽고 고친다. 읽기·쓰기는 R6-02 의 링크를 거절하는
//! 대상 열기다. 복사분이 사라졌거나 링크·폴더·FIFO 로 바뀌었거나 읽을 수 없으면 엔진 오류로 멈춘다(설계 D7·D8, Python 은 경고 뒤
//! 건너뛴다). UTF-8 이 아닌 파일만 그 채널의 대상이 아니다.
//!
//! 자동 채우기는 하네스를 R4-05 감시(`run_with_first_event_watchdog`)로 대상 폴더에서 띄운다. 회신은 파일에 쓰지 않고 제안으로만
//! 돌려준다. 하네스 쪽 실패와 회신 없음은 raw 파일(폴더 0700, 파일 0600)에 원문을 남기고 `FillReport::Failed` 다. 엔진 쪽 실패(시간
//! 값, local.conf, 정리, 파이프, 준비, 파일 쓰기)와 Ctrl+C 는 엔진 오류다. 프롬프트 파일은 어떤 끝에서든 지운다.

use crate::clock::{now_local_compact, Clock};
use crate::conf_store;
use crate::env::Env;
use crate::fs::{os_error_text, utf8_error_message, OS_ERROR_KIND};
use crate::harness::contract::{model_source, parse_codex_json, parse_opencode_json, ListingCtx, ListingError, OPENCODE_ATTACHED_MSG};
use crate::harness::delegate_run::py_format_g;
use crate::harness::watchdog::{
    first_event_timeout_default, format_partial_output, harness_cap_advisory, idle_timeout_for_signal, resolve_harness_profile,
    run_with_first_event_watchdog, stall_retries_default, watchdog_execution_budget, CapAdvisoryText, Completed, HarnessProfile, TimeoutAxis,
    WatchdogError, WatchdogFailure, WatchdogRun, POLL_INTERVAL_SEC,
};
use crate::install_files::{
    chmod_dest_dir, create_new_nofollow, dest_leaf_kind, ensure_dest_dir, read_dest_bytes, read_dest_text, shown_path,
    write_dest_text_keeping_newlines, CopyAction, DestRoot,
};
use crate::out::Out;
use crate::paths::display;
use crate::process::{
    child_env_of, child_path, resolve_executable, ChildEnv, ExecSearch, InterruptGuard, LaunchError, MonotonicClock, RealLauncher, SpawnSpec,
    KILL_GRACE,
};
use crate::random::fill_random;
use pm_core::agy_session_rules::{turn_input, turn_reply};
use pm_core::conf_schema::PROGRESS_SIGNAL_NONE;
use pm_core::exit::EngineError;
use pm_core::fill_rules::{
    consumption_time_tokens, fill_capable_harnesses, fill_driver, fill_limits_line, fill_prompt, mark_todo_lines, model_choice_lines,
    parse_model_choice, path_order, sed_exclude_relpaths, should_substitute, substitute_text, FillDriver, FillReport, PromptTransport, FILL_DIR,
    OPENCODE_MODEL_SOURCE_HARNESS, OPENCODE_MODEL_TOKEN, PLAYBOOK_LOCAL_RELPATH, PLAYBOOK_LOCAL_STUB,
};
use pm_core::install_rules::{FREE_FORM_TOKENS, HARNESS_TEMPLATE_DIRS, REGISTERED_HARNESSES};
use pm_core::manifest_rules::{parse_manifest_text, MANIFEST_SELF_REL};
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// raw·프롬프트 파일 권한(unix, umask 적용 전).
const PRIVATE_FILE_MODE: u32 = 0o600;
const PRIVATE_DIR_MODE: u32 = 0o700;
/// 스텁 파일 권한(Python 기본 0o666, umask 적용).
const STUB_FILE_MODE: u32 = 0o666;
/// 이름 겹침 상한과 무작위 바이트 수(`secrets.token_hex(4)`).
const PRIVATE_NAME_ATTEMPTS: usize = 100;
const PRIVATE_NAME_RANDOM_BYTES: usize = 4;
const LOCAL_CONF_REL: [&str; 2] = [".project_manager", "local.conf"];
/// 회신 없음의 raw 머리(Rust 판 새 글, 설계 표 5-2).
const NO_REPLY_HEAD: &str = "[하니스 회신 없음 — 출력에서 제안 글을 찾지 못함]";
const PATHEXT_ENV: &str = "PATHEXT";
const PATH_ENV: &str = "PATH";

fn engine_error(kind: &str, detail: impl std::fmt::Display) -> EngineError {
    EngineError::new(kind, detail.to_string())
}

// ── 복사분 읽기 ──

/// 대상 manifest 의 치환 제외(`_dest_sed_exclude`) — 링크를 거절하며 읽고, 없으면 `FileNotFoundError` 다(옛 리터럴 집합으로 대신하지
/// 않는다, C4).
fn dest_sed_exclude(dest: &DestRoot) -> Result<BTreeSet<String>, EngineError> {
    Ok(sed_exclude_relpaths(&parse_manifest_text(&read_dest_text(dest, MANIFEST_SELF_REL)?)))
}

/// 복사분 하나를 글로 — UTF-8 이 아니면 None(그 채널의 대상이 아님). 읽기 실패는 엔진 오류다.
fn copied_text(dest: &DestRoot, rel: &str) -> Result<Option<String>, EngineError> {
    Ok(String::from_utf8(read_dest_bytes(dest, rel)?).ok())
}

/// 복사분 전부에서 토큰마다 있는가 — 파일을 한 번씩 읽는다(교체·사라짐은 "토큰 없음" 이 아니라 엔진 오류).
fn tokens_present(dest: &DestRoot, copied: &[String], tokens: &[&str]) -> Result<Vec<bool>, EngineError> {
    let mut present = vec![false; tokens.len()];
    for rel in path_order(copied) {
        let Some(text) = copied_text(dest, rel)? else { continue };
        for (index, token) in tokens.iter().enumerate() {
            present[index] |= text.contains(token);
        }
    }
    Ok(present)
}

/// `substitute_placeholders(dest_root, subs, copied)` — 복사분 가운데 치환 대상(대상 manifest 제외, engine.manifest 제외)에 한 번 훑는
/// 치환을 하고 바뀐 파일 수를 돌려준다. 소비 시점 토큰은 그 파일에서 넣지 않는다. 빈 값은 넣지 않는다.
pub fn substitute_placeholders(dest: &DestRoot, subs: &[(&str, &str)], copied: &[String]) -> Result<usize, EngineError> {
    let exclude = dest_sed_exclude(dest)?;
    let mut changed = 0;
    for rel in path_order(copied) {
        if !should_substitute(rel, &exclude) {
            continue;
        }
        let Some(text) = copied_text(dest, rel)? else { continue };
        let owned = consumption_time_tokens(rel);
        let active: Vec<(&str, &str)> = subs.iter().copied().filter(|(token, _)| !owned.contains(token)).collect();
        if let Some(new_text) = substitute_text(&text, &active) {
            write_dest_text_keeping_newlines(dest, rel, &new_text)?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// `_substitute_model_token` — 치환 대상 복사분의 모델 토큰을 `model` 로 바꾸고 바뀐 파일 수를 돌려준다.
fn substitute_model_token(dest: &DestRoot, model: &str, copied: &[String]) -> Result<usize, EngineError> {
    let exclude = dest_sed_exclude(dest)?;
    let mut changed = 0;
    for rel in path_order(copied) {
        if !should_substitute(rel, &exclude) {
            continue;
        }
        let Some(text) = copied_text(dest, rel)? else { continue };
        if text.contains(OPENCODE_MODEL_TOKEN) {
            write_dest_text_keeping_newlines(dest, rel, &text.replace(OPENCODE_MODEL_TOKEN, model))?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// `_fill_targets` — 복사분에 남은 자유서술 토큰(`FREE_FORM_TOKENS` 차례).
pub fn fill_targets(dest: &DestRoot, copied: &[String]) -> Result<Vec<&'static str>, EngineError> {
    let present = tokens_present(dest, copied, &FREE_FORM_TOKENS)?;
    Ok(FREE_FORM_TOKENS.into_iter().zip(present).filter_map(|(token, found)| found.then_some(token)).collect())
}

/// `_plan_fill_targets` — 복사할 출하 파일(UTF-8 글)에 남은 자유서술 토큰. 출하 바이트를 읽으므로 실패가 없다(U1-A).
pub fn plan_fill_targets(actions: &[CopyAction]) -> Vec<&'static str> {
    let texts: Vec<&str> = actions.iter().filter_map(|action| std::str::from_utf8(action.source.bytes).ok()).collect();
    FREE_FORM_TOKENS.into_iter().filter(|token| texts.iter().any(|text| text.contains(token))).collect()
}

/// `_plan_opencode_model_targets` — 복사할 출하 파일에 모델 토큰이 있는가.
pub fn plan_opencode_model_targets(actions: &[CopyAction]) -> bool {
    actions.iter().any(|action| std::str::from_utf8(action.source.bytes).is_ok_and(|text| text.contains(OPENCODE_MODEL_TOKEN)))
}

/// `_mark_todos` — 복사분의 토큰 줄에 TODO 표시를 붙이고 실제로 표시한 토큰(정렬)을 돌려준다.
fn mark_todos(dest: &DestRoot, tokens: &[&str], copied: &[String]) -> Result<Vec<String>, EngineError> {
    let mut marked: BTreeSet<String> = BTreeSet::new();
    for rel in path_order(copied) {
        let Some(text) = copied_text(dest, rel)? else { continue };
        if let Some((new_text, todos)) = mark_todo_lines(&text, tokens) {
            write_dest_text_keeping_newlines(dest, rel, &new_text)?;
            marked.extend(todos);
        }
    }
    Ok(marked.into_iter().collect())
}

/// `_run_manual_fill` — 채울 토큰이 없으면 `NothingToFill`, 있으면 TODO 표시.
pub fn run_manual_fill(dest: &DestRoot, copied: &[String]) -> Result<FillReport, EngineError> {
    let tokens = fill_targets(dest, copied)?;
    if tokens.is_empty() {
        return Ok(FillReport::NothingToFill);
    }
    Ok(FillReport::Marked { todos: mark_todos(dest, &tokens, copied)? })
}

// ── 자동 채우기 ──

/// 모르는 채우기 하네스(Python `_build_runner_argv` 의 `ValueError`).
fn unknown_fill_harness(harness: &str) -> EngineError {
    engine_error(
        "값 오류",
        format!(
            "_build_runner_argv: 미지원 fill harness {} — 지원: {}. 말없이 대체하지 않음(잘못된 바이너리 호출·오표기 방지·runner 매핑에 명시 등록 필요).",
            py_repr_str(harness),
            fill_capable_harnesses().join("·")
        ),
    )
}

/// `_build_runner_argv(harness, dest_root, prompt_file)` — 프롬프트는 실행 인자에 싣지 않는다. opencode 는 `--file` 프롬프트 파일이
/// 있어야 한다.
pub fn fill_argv(harness: &str, dest_shown: &str, prompt_file_shown: Option<&str>) -> Result<Vec<String>, EngineError> {
    let driver = fill_driver(harness).ok_or_else(|| unknown_fill_harness(harness))?;
    let mut argv: Vec<String> = driver.command.iter().map(|word| word.to_string()).collect();
    match driver.harness {
        "opencode" => {
            let prompt_file = prompt_file_shown
                .ok_or_else(|| engine_error("값 오류", "opencode 채우기는 --file 프롬프트 파일이 있어야 한다"))?;
            argv.extend([OPENCODE_ATTACHED_MSG, "--file", prompt_file, "--format", "json", "--standalone"].map(str::to_string));
        }
        "codex" => argv.extend(["--json", "-s", "workspace-write", "--skip-git-repo-check", "-C", dest_shown].map(str::to_string)),
        "agy" => argv.extend(["stream-json", "--output-format", "stream-json"].map(str::to_string)),
        _ => {}
    }
    Ok(argv)
}

/// 자동 채우기의 입력. `env` 는 이 프로세스 환경(자식 환경의 바탕, `PATH`·`PATHEXT`, `PM_OC_*`), `base` 는 실행 파일 찾기 기준
/// 폴더, `clock` 은 감시 시계, `wall` 은 raw·프롬프트 파일 이름의 현지 시각, `interrupt` 는 부르는 쪽이 건 Ctrl+C 처리기다.
pub struct AutoFill<'a> {
    pub dest: &'a DestRoot,
    pub harness: &'static str,
    pub copied: &'a [String],
    pub env: &'a Env,
    pub base: &'a Path,
    pub clock: Arc<dyn MonotonicClock>,
    pub wall: &'a dyn Clock,
    pub interrupt: Option<&'a InterruptGuard>,
}

/// 감시 실행의 끝 — 회신, 또는 raw 파일에 쓸 원문(채우기 실패).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FillOutcome {
    Reply(String),
    Failed(String),
}

/// 띄우기 전에 푼 시간 값.
struct FillLimits {
    profile: HarnessProfile,
    idle: Option<f64>,
    first_event: Option<f64>,
    retries: u32,
}

/// 대상 local.conf 값 — 없으면 빈 설정, 그 밖의 읽기 실패(폴더, 권한, UTF-8 아님)는 엔진 오류다(D11).
fn fill_local_conf(dest: &Path) -> Result<Vec<(String, String)>, EngineError> {
    let path: PathBuf = LOCAL_CONF_REL.iter().fold(dest.to_path_buf(), |path, part| path.join(part));
    Ok(conf_store::load(&path)?.values)
}

/// 프로필(local.conf 덮어쓰기 포함)과 첫 이벤트 창·재시도. 깨진 값은 엔진 오류다(R4-05 D11·D12).
fn resolve_limits(driver: &FillDriver, conf: &[(String, String)], env: &Env) -> Result<FillLimits, EngineError> {
    let profile = resolve_harness_profile(driver.harness, conf, None, None, None)?;
    let signal = if driver.emits_progress { profile.progress_signal } else { PROGRESS_SIGNAL_NONE };
    let idle = idle_timeout_for_signal(signal, Some(profile.idle_timeout)).map_err(|error| engine_error("값 오류", error))?;
    let (first_event, retries) =
        if profile.startup_watchdog { (Some(first_event_timeout_default(env)?), stall_retries_default(env)?) } else { (None, 0) };
    Ok(FillLimits { profile, idle, first_event, retries })
}

/// 무작위 16진 8자(`secrets.token_hex(4)`).
fn random_hex() -> Result<String, EngineError> {
    let mut bytes = [0u8; PRIVATE_NAME_RANDOM_BYTES];
    fill_random(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// `_write_fill_private_file` — `FILL_DIR/<prefix><16진 8자><suffix>` 를 성분마다 링크를 거절하며 0600·새로 만들기로 쓰고 대상 기준
/// `/` 경로를 돌려준다. 폴더는 0700 으로 맞춘다. 이름이 100번 겹치면 `FileExistsError`.
fn write_fill_private_file(dest: &DestRoot, prefix: &str, suffix: &str, text: &str) -> Result<String, EngineError> {
    dest.check_unchanged()?;
    ensure_dest_dir(dest, FILL_DIR)?;
    chmod_dest_dir(dest, FILL_DIR, PRIVATE_DIR_MODE)?;
    for _ in 0..PRIVATE_NAME_ATTEMPTS {
        let rel = format!("{FILL_DIR}/{prefix}{}{suffix}", random_hex()?);
        let Some(mut file) = create_new_nofollow(dest.path(), Path::new(&rel), PRIVATE_FILE_MODE, false)? else { continue };
        file.write_all(text.as_bytes()).map_err(|error| io_engine_error(&error, Some(&dest_path(dest, &rel))))?;
        return Ok(rel);
    }
    Err(engine_error("OS 오류", "fill raw 고유 파일명 생성 100회 충돌"))
}

/// OS 오류 → 엔진 오류(종류 `OS 오류`, 글 꼴 `설명 (os error N): '경로'`).
fn io_engine_error(error: &std::io::Error, path: Option<&Path>) -> EngineError {
    let text = os_error_text(error);
    let detail = match path {
        Some(path) => format!("{text}: {}", py_repr_str(&display(path))),
        None => text,
    };
    engine_error(OS_ERROR_KIND, detail)
}

/// 대상 기준 `/` 경로의 절대 경로(마디마다 잇는다).
fn dest_path(dest: &DestRoot, rel: &str) -> PathBuf {
    rel.split('/').fold(dest.path().to_path_buf(), |path, part| path.join(part))
}

/// `/` 경로를 OS 표기로(Python `Path.relative_to` 의 `str`).
fn os_relative(rel: &str) -> String {
    display(&rel.split('/').collect::<PathBuf>())
}

/// 프롬프트 파일 지우기(어떤 끝에서든). 지우지 못하면 엔진 오류다.
fn remove_prompt_file(dest: &DestRoot, rel: &str) -> Result<(), EngineError> {
    let path = dest_path(dest, rel);
    std::fs::remove_file(&path).map_err(|error| io_engine_error(&error, Some(&path)))
}

/// 감시 실패 → 엔진 오류(띄우기 준비·정리·파이프·시간 값·Ctrl+C).
fn watchdog_engine_error(error: &WatchdogError) -> EngineError {
    let mut engine = EngineError::new(error.type_name(), error.to_string());
    if let Some(cleanup) = &error.cleanup {
        engine = engine.caused_by(format!("ProcessCleanupError: {cleanup}"));
    }
    engine
}

/// 감시 결과를 회신·채우기 실패·엔진 오류로 가른다(설계 표 5-2). 회신은 claude 는 stdout 그대로, codex·opencode 는 R4-05 판독, agy 는
/// 성공한 턴의 답이고 앞뒤 공백을 떼면 비는 회신은 회신 없음이다(D1~D4). 정상 끝의 stderr 는 회신에 넣지 않는다(D15).
pub fn classify_fill_run(harness: &str, run: Result<Completed, WatchdogError>) -> Result<FillOutcome, EngineError> {
    let error = match run {
        Ok(done) if done.returncode == 0 => {
            let reply = match harness {
                "codex" => parse_codex_json(&done.stdout).1,
                "opencode" => parse_opencode_json(&done.stdout).1,
                "agy" => turn_reply(&done.stdout),
                _ => Some(done.stdout.clone()),
            };
            return Ok(match reply.filter(|reply| !py_strip(reply).is_empty()) {
                Some(reply) => FillOutcome::Reply(reply),
                None => FillOutcome::Failed(format_partial_output(NO_REPLY_HEAD, &done.stdout, &done.stderr)),
            });
        }
        Ok(done) => {
            let mut output = done.stdout;
            if !done.stderr.is_empty() {
                output.push_str(&format!("\n[stderr]\n{}", done.stderr));
            }
            return Ok(FillOutcome::Failed(output));
        }
        Err(error) => error,
    };
    if error.cleanup.is_some() {
        return Err(watchdog_engine_error(&error));
    }
    let failed = match &error.failure {
        WatchdogFailure::Timeout { axis, threshold, silence } => {
            let kind = if *axis == TimeoutAxis::Idle { "무진행 임계" } else { "벽시계 백스톱" };
            let silence = silence.map_or_else(String::new, |silence| format!(" · 실측 침묵 {silence:.0}초"));
            format_partial_output(
                &format!("[하니스 타임아웃 — {kind} {threshold:.0}초 도달{silence}; 자동 재시도 안 함 — 출력 확인 후 수동 재시도]"),
                &error.stdout,
                &error.stderr,
            )
        }
        WatchdogFailure::Stall { threshold, message, .. } => format_partial_output(
            &format!("[하니스 첫-이벤트 stall {threshold:.0}초 — 재시도 소진: {message}]"),
            &error.stdout,
            &error.stderr,
        ),
        WatchdogFailure::Launch(LaunchError::NotFound { name }) => format!("[하니스 명령 '{name}' 를 찾을 수 없음 — 설치/PATH 확인]"),
        WatchdogFailure::Launch(launch @ LaunchError::Exec { .. }) => format_partial_output(&format!("[하니스 실행 오류: {launch}]"), "", ""),
        WatchdogFailure::Launch(_)
        | WatchdogFailure::Cleanup(_)
        | WatchdogFailure::Io(_)
        | WatchdogFailure::InvalidTimeout(_)
        | WatchdogFailure::Interrupted => return Err(watchdog_engine_error(&error)),
    };
    Ok(FillOutcome::Failed(failed))
}

/// `run_fill(dest_root, harness, live=True)` — 채울 토큰(없으면 `NothingToFill`) → 드라이버·local.conf·시간 값(프롬프트 파일 전) → 상한
/// 줄(표준 오류) → 뿌리 확인 → 프롬프트 파일(파일 전달만) → 대상 폴더에서 감시 실행(감시 기록 줄은 표준 오류) → 프롬프트 파일 지우기
/// → 끝 가르기 → 채우기 실패면 raw 파일.
pub fn run_auto_fill(fill: &AutoFill, out: &Out) -> Result<FillReport, EngineError> {
    let dest = fill.dest;
    let tokens = fill_targets(dest, fill.copied)?;
    if tokens.is_empty() {
        return Ok(FillReport::NothingToFill);
    }
    let driver = fill_driver(fill.harness).ok_or_else(|| unknown_fill_harness(fill.harness))?;
    let conf = fill_local_conf(dest.path())?;
    let limits = resolve_limits(driver, &conf, fill.env)?;
    let pathext = fill.env.get(PATHEXT_ENV)?;
    out.err_line(&fill_limits_line(limits.idle, limits.profile.wall_timeout));
    dest.check_unchanged()?;
    let dest_shown = display(dest.path());
    let prompt = fill_prompt(&dest_shown, &tokens);
    let prompt_rel = match driver.transport {
        PromptTransport::File => {
            let stamp = now_local_compact(fill.wall)?;
            Some(write_fill_private_file(dest, &format!("pm_import_fill_prompt_{stamp}_"), ".md", &prompt)?)
        }
        PromptTransport::Stdin | PromptTransport::StdinEvent => None,
    };
    let run = run_driver(fill, driver, &limits, &dest_shown, &prompt, prompt_rel.as_deref(), pathext, out);
    if let Some(rel) = &prompt_rel {
        remove_prompt_file(dest, rel)?;
    }
    let (argv, result) = run?;
    match classify_fill_run(driver.harness, result)? {
        FillOutcome::Reply(reply) => Ok(FillReport::Suggested { harness: driver.harness, argv, tokens, reply }),
        FillOutcome::Failed(text) => {
            let stamp = now_local_compact(fill.wall)?;
            let rel = write_fill_private_file(dest, &format!("pm_import_fill_{}_{stamp}_", driver.harness), ".txt", &text)?;
            Ok(FillReport::Failed { harness: driver.harness, argv, raw_shown: os_relative(&rel) })
        }
    }
}

/// argv 를 만들고 감시 실행 한 번. (argv, 감시 결과).
#[allow(clippy::too_many_arguments)]
fn run_driver(
    fill: &AutoFill,
    driver: &FillDriver,
    limits: &FillLimits,
    dest_shown: &str,
    prompt: &str,
    prompt_rel: Option<&str>,
    pathext: Option<&str>,
    out: &Out,
) -> Result<(Vec<String>, Result<Completed, WatchdogError>), EngineError> {
    let prompt_shown = prompt_rel.map(|rel| shown_path(fill.dest.path(), rel));
    let argv = fill_argv(driver.harness, dest_shown, prompt_shown.as_deref())?;
    let child_env: ChildEnv = child_env_of(fill.env);
    let path = child_path(&child_env).map(|path| path.to_os_string());
    let spec = SpawnSpec {
        argv: argv.clone(),
        cwd: Some(fill.dest.path().to_path_buf()),
        env: child_env,
        stdin: match driver.transport {
            PromptTransport::Stdin => Some(prompt.to_string()),
            PromptTransport::StdinEvent => Some(turn_input(prompt)),
            PromptTransport::File => None,
        },
        grace: KILL_GRACE,
    };
    let mut launcher =
        RealLauncher { spec, search: ExecSearch { path: path.as_deref(), pathext, base: fill.base }, clock: Arc::clone(&fill.clock) };
    let run = WatchdogRun {
        argv: &argv,
        first_event_timeout: limits.first_event,
        overall_timeout: limits.profile.wall_timeout,
        retries: limits.retries,
        idle_timeout: limits.idle,
        poll_interval: POLL_INTERVAL_SEC,
    };
    let result = run_with_first_event_watchdog(&run, &mut launcher, fill.clock.as_ref(), &mut |line| out.err_line(line), &mut || {}, fill.interrupt);
    Ok((argv, result))
}

/// `fill_harness_cap_advisory(harness, cwd)` — 위임·리뷰와 같은 호출층 상한 판정(안내 글만, 막지 않는다). 깨진 local.conf·환경 값은
/// 엔진 오류다.
pub fn fill_harness_cap_advisory(harness: &str, dest: &Path, env: &Env) -> Result<Option<String>, EngineError> {
    let driver = fill_driver(harness).ok_or_else(|| unknown_fill_harness(harness))?;
    let conf = fill_local_conf(dest)?;
    let limits = resolve_limits(driver, &conf, env)?;
    let budget = watchdog_execution_budget(limits.profile.wall_timeout, limits.first_event, limits.retries);
    let missing = |_harness: &str, key: &str, required: i64| {
        format!("[fill auto] 경고: 호출층 상한 {key} 미해소 — 실행+정리+부분 산출물 보존 여유 {required}s 이상을 설정하세요.")
    };
    let invalid = |_harness: &str, key: &str, raw: Option<&str>, required: i64| {
        let shown = raw.map_or_else(|| "None".to_string(), py_repr_str);
        format!("[fill auto] 경고: 호출층 상한 {key}={shown} 해석 불가 — 실행+정리+부분 산출물 보존 여유 {required}s 이상을 설정하세요.")
    };
    let low = |_harness: &str, key: &str, cap: f64, required: i64| {
        format!(
            "[fill auto] 경고: 호출층 상한 {key}={}s < 실행+정리+부분 산출물 보존 여유 {required}s — 엔진 진단/부분 산출물 보존 전에 하네스가 kill할 수 있습니다. {key}를 상향하세요.",
            py_format_g(cap)
        )
    };
    Ok(harness_cap_advisory(env, budget, &CapAdvisoryText { missing: Some(&missing), invalid: &invalid, low: &low }))
}

// ── opencode 모델 고르기 ──

/// 대화형 고르기의 입력 — 단말인가, 읽을 줄.
pub struct ModelPrompt<'a> {
    pub tty: bool,
    pub input: &'a mut dyn BufRead,
}

/// 모델 해소 경로(`ModelResolveResult.path`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelPath {
    Inactive,
    Flag,
    Conf,
    Interactive,
    Todo,
}

/// 모델 해소 결과. `available` 은 조회가 성공했을 때의 목록(아니면 빈 목록).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelResolution {
    pub path: ModelPath,
    pub model: Option<String>,
    pub changed: usize,
    pub available: Vec<String>,
    pub note: String,
}

/// `_prompt_model_choice` — 목록과 입력 안내를 쓰고 한 줄을 읽는다. UTF-8 이 아닌 입력·읽기 실패는 엔진 오류다.
fn prompt_model_choice(models: &[String], input: &mut dyn BufRead, out: &Out) -> Result<Option<String>, EngineError> {
    let (lines, prompt) = model_choice_lines(models);
    for line in &lines {
        out.line(line);
    }
    out.prompt(&prompt);
    let mut bytes = Vec::new();
    let read = input.read_until(b'\n', &mut bytes).map_err(|error| io_engine_error(&error, None))?;
    if read == 0 {
        return Ok(None);
    }
    let line = std::str::from_utf8(&bytes).map_err(|error| engine_error("UTF-8 오류", utf8_error_message(&bytes, &error)))?;
    Ok(parse_model_choice(models, Some(line)))
}

/// `resolve_opencode_model` — 복사분에 모델 토큰이 없으면 `Inactive`. 있으면 (1) `--opencode-model` 값으로 치환하고 목록에 없으면
/// 경고(사용자 값 그대로) (2) local.conf 값이 있으면 파일을 바꾸지 않는다 (3) 단말이고 목록이 있으면 번호로 골라 치환 (4) 그 밖은
/// 바꾸지 않고 경고(뒤의 그리기가 TODO 줄로 그린다). `lister` 는 모델 목록 조회다(제품은 `list_install_models`, `Ok(None)` 은 조회
/// 실패).
#[allow(clippy::too_many_arguments)]
pub fn resolve_opencode_model(
    dest: &DestRoot,
    copied: &[String],
    model_arg: Option<&str>,
    configured: Option<&str>,
    prompt: ModelPrompt,
    lister: &mut dyn FnMut() -> Result<Option<Vec<String>>, EngineError>,
    out: &Out,
) -> Result<ModelResolution, EngineError> {
    if !tokens_present(dest, copied, &[OPENCODE_MODEL_TOKEN])?[0] {
        return Ok(ModelResolution {
            path: ModelPath::Inactive,
            model: None,
            changed: 0,
            available: Vec::new(),
            note: "opencode 모델 토큰 미잔존 — 해소 단계 비활성(claude-only).".to_string(),
        });
    }
    if let Some(model) = model_arg.filter(|model| !model.is_empty()) {
        let changed = substitute_model_token(dest, model, copied)?;
        let available = lister()?.unwrap_or_default();
        if !available.is_empty() && !available.iter().any(|known| known == model) {
            out.err_line(&format!(
                "경고: --opencode-model '{model}' 가 opencode 모델 가용 목록에 없습니다 (사용자 의도 존중·그대로 치환됨). 가용: {}.",
                available.join(", ")
            ));
        }
        return Ok(ModelResolution {
            path: ModelPath::Flag,
            model: Some(model.to_string()),
            changed,
            available,
            note: format!("--opencode-model 명시값으로 치환({changed} 파일)."),
        });
    }
    if let Some(configured) = configured.filter(|model| !model.is_empty()) {
        return Ok(ModelResolution {
            path: ModelPath::Conf,
            model: Some(configured.to_string()),
            changed: 0,
            available: Vec::new(),
            note: format!("이 홈 local.conf 의 harness.opencode.pro_model '{configured}' 로 그린다."),
        });
    }
    let listed = lister()?;
    let ok = listed.is_some();
    let available = listed.unwrap_or_default();
    let reason = if prompt.tty && !available.is_empty() {
        if let Some(choice) = prompt_model_choice(&available, prompt.input, out)? {
            let changed = substitute_model_token(dest, &choice, copied)?;
            return Ok(ModelResolution {
                path: ModelPath::Interactive,
                note: format!("대화형 선택 '{choice}' 로 치환({changed} 파일)."),
                model: Some(choice),
                changed,
                available,
            });
        }
        "대화형 선택 건너뜀"
    } else if !ok {
        "opencode 바이너리 부재 또는 opencode 모델 목록 조회 실패"
    } else if !prompt.tty {
        "비대화형(CI·파이프) — 블로킹 프롬프트 회피"
    } else {
        "가용 모델 없음"
    };
    let listed_text = if available.is_empty() { String::new() } else { format!(" 가용: {}.", available.join(", ")) };
    out.err_line(&format!(
        "경고: {OPENCODE_MODEL_TOKEN} 미치환({reason}) — TODO 로 표시합니다. --opencode-model PROVIDER/MODEL 로 명시하거나 설치 뒤 pm config apply --set harness.opencode.pro_model=PROVIDER/MODEL 을 실행하세요.{listed_text}"
    ));
    Ok(ModelResolution { path: ModelPath::Todo, model: None, changed: 0, available, note: format!("치환 안 함({reason}) — TODO 표시로 대체.") })
}

/// `_real_models_runner(source, root)` — `root`(설치 대상)에서 opencode 모델 목록을 조회한다. 계약 실패(PATH 에 없음, 종료 코드,
/// 시간 초과, 판독 실패)는 사유 줄(`… — 모델 자동해소 skip`, 표준 오류) 뒤 `Ok(None)`, 그 밖의 실패(Ctrl+C 포함)는 엔진 오류다.
pub fn list_install_models(root: &Path, child_env: &ChildEnv, ctx: &ListingCtx, out: &Out) -> Result<Option<Vec<String>>, EngineError> {
    let source = model_source(OPENCODE_MODEL_SOURCE_HARNESS).expect("opencode 는 모델 원천 표에 있다");
    let listed = ctx.listings.borrow_mut().get(source, root, child_env, ctx.env, ctx.base, Arc::clone(&ctx.clock), ctx.interrupt);
    match listed {
        Ok(listing) => Ok(Some(listing.models)),
        Err(ListingError::Contract(error)) => {
            out.err_line(&format!("{error} — 모델 자동해소 skip"));
            Ok(None)
        }
        Err(ListingError::Engine(error)) => Err(error),
    }
}

// ── playbook 스텁·실행 파일 ──

/// 스텁 결과.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StubStatus {
    Created,
    Preserved,
}

/// `ensure_pm_playbook_local_stub` — 스텁 자리에 무엇이든 있으면(끊긴 링크 포함) 보존, 없으면 링크를 거절하며 새로 만든다. 조상이
/// 링크·파일이거나 만들 수 없으면 엔진 오류다(D9, Python 은 경고 뒤 생략).
pub fn ensure_playbook_local_stub(dest: &DestRoot) -> Result<StubStatus, EngineError> {
    if dest_leaf_kind(dest, PLAYBOOK_LOCAL_RELPATH)?.is_some() {
        return Ok(StubStatus::Preserved);
    }
    let parent = PLAYBOOK_LOCAL_RELPATH.rsplit_once('/').map_or("", |(parent, _)| parent);
    ensure_dest_dir(dest, parent)?;
    let Some(mut file) = create_new_nofollow(dest.path(), Path::new(PLAYBOOK_LOCAL_RELPATH), STUB_FILE_MODE, false)? else {
        return Err(engine_error(
            "OS 오류",
            format!("{} 가 이미 있다 — 확인 뒤 스텁 자리에 파일이 생겼습니다", py_repr_str(PLAYBOOK_LOCAL_RELPATH)),
        ));
    };
    file.write_all(PLAYBOOK_LOCAL_STUB.as_bytes()).map_err(|error| io_engine_error(&error, Some(&dest_path(dest, PLAYBOOK_LOCAL_RELPATH))))?;
    Ok(StubStatus::Created)
}

/// `_harness_binary_available(harness)` — 하네스를 띄우는 자리와 같은 실행 파일 찾기(`resolve_executable`, Windows 는 PATHEXT).
/// 등록 하네스가 아니면 `ValueError`.
pub fn harness_binary_available(harness: &str, env: &Env, base: &Path) -> Result<bool, EngineError> {
    if !HARNESS_TEMPLATE_DIRS.iter().any(|(name, _)| *name == harness) {
        let known: Vec<&str> = HARNESS_TEMPLATE_DIRS.iter().map(|(name, _)| *name).collect();
        return Err(engine_error(
            "값 오류",
            format!("미등록 fill harness의 바이너리를 판정할 수 없습니다: {} — 지원: {}", py_repr_str(harness), known.join(", ")),
        ));
    }
    let search = ExecSearch { path: env.get_os(PATH_ENV), pathext: env.get(PATHEXT_ENV)?, base };
    match resolve_executable(harness, &search) {
        Ok(_) => Ok(true),
        Err(LaunchError::NotFound { .. }) => Ok(false),
        Err(other) => Err(engine_error(other.type_name(), other)),
    }
}

/// `installed_harnesses()` — 등록 하네스 가운데 PATH 에 실행 파일이 있는 것(등록 차례).
pub fn installed_harnesses(env: &Env, base: &Path) -> Result<Vec<&'static str>, EngineError> {
    let mut found = Vec::new();
    for harness in REGISTERED_HARNESSES {
        if harness_binary_available(harness, env, base)? {
            found.push(harness);
        }
    }
    Ok(found)
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::out::{Encoding, Sink};
    use crate::shipped::{entry_shipping, template_manifest, EntryShipping};
    use crate::tempdir::TempDir;
    use pm_core::fill_rules::{substitution_map, TODO_MARKER};
    use pm_core::shipped_rules::template_dirs as registered_template_dirs;
    use std::cell::RefCell;
    use std::rc::Rc;

    const MANIFEST: &str = ".project_manager/wiki/pm_role.md\n.project_manager/wiki/pm_new.md\n.project_manager/wiki/pm_state.template.md\nCLAUDE.md    @render\n";
    #[cfg(unix)]
    const OUTSIDE: &str = "밖 파일 {{PROJECT_NAME}} {{PROJECT_CONSTRAINTS}} {{OPENCODE_PRO_MODEL}}\n";

    /// 메모리 출력기.
    #[derive(Clone, Default)]
    struct Capture(Rc<RefCell<Vec<u8>>>);

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Capture {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).unwrap()
        }
    }

    fn memory_out() -> (Out, Capture, Capture) {
        let (stdout, stderr) = (Capture::default(), Capture::default());
        let sink = |capture: &Capture| Sink { writer: Box::new(capture.clone()), terminal: false, encoding: Encoding::Utf8 };
        (Out::new(sink(&stdout), sink(&stderr)), stdout, stderr)
    }

    /// 대상 홈 — `files` 를 쓰고 그 경로를 복사분으로 돌려준다. engine.manifest 는 따로 둔다.
    /// Windows `\\?\` 앞붙임을 뗀 경로(UNC 꼴은 그대로).
    fn plain_path(path: &Path) -> PathBuf {
        let text = path.to_string_lossy();
        match text.strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
            _ => path.to_path_buf(),
        }
    }

    struct Home {
        _tmp: TempDir,
        root: PathBuf,
        /// 대상 밖 파일(링크 시험이 가리키는 자리, Unix 만).
        #[cfg(unix)]
        outside: PathBuf,
    }

    impl Home {
        fn new(files: &[(&str, &str)]) -> (Home, Vec<String>) {
            let tmp = TempDir::new();
            // 시험 임시 폴더는 canonicalize 결과라 Windows 에서 `\\?\` 가 붙는다. 제품이 받는 보통 경로로 쓴다.
            let base = plain_path(tmp.path());
            let root = base.join("inst");
            #[cfg(unix)]
            let outside = {
                let outside = base.join("outside.md");
                std::fs::write(&outside, OUTSIDE).unwrap();
                outside
            };
            let home = Home {
                root,
                #[cfg(unix)]
                outside,
                _tmp: tmp,
            };
            home.write(MANIFEST_SELF_REL, MANIFEST);
            for (rel, text) in files {
                home.write(rel, text);
            }
            (home, files.iter().map(|(rel, _)| rel.to_string()).collect())
        }
        fn path(&self, rel: &str) -> PathBuf {
            rel.split('/').fold(self.root.clone(), |path, part| path.join(part))
        }
        fn write(&self, rel: &str, text: &str) {
            let path = self.path(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.path(rel)).unwrap()
        }
        fn pin(&self) -> DestRoot {
            DestRoot::pin(&self.root).unwrap()
        }
        #[cfg(unix)]
        fn outside_text(&self) -> String {
            std::fs::read_to_string(&self.outside).unwrap()
        }
        /// 폴더의 파일 이름들(임시 파일이 남지 않았는지 보는 데 쓴다).
        fn names(&self, rel_dir: &str) -> Vec<String> {
            let mut names: Vec<String> = match std::fs::read_dir(self.path(rel_dir)) {
                Ok(entries) => entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect(),
                Err(_) => Vec::new(),
            };
            names.sort();
            names
        }
    }

    fn subs(name: &str) -> Vec<(&'static str, String)> {
        substitution_map(name, "2026-12-11").to_vec()
    }

    fn borrowed<'s>(subs: &'s [(&'static str, String)]) -> Vec<(&'static str, &'s str)> {
        subs.iter().map(|(token, value)| (*token, value.as_str())).collect()
    }

    fn no_listing() -> Result<Option<Vec<String>>, EngineError> {
        Ok(Some(vec!["m/one".to_string(), "m/two".to_string()]))
    }

    fn not_tty<'i>(input: &'i mut &[u8]) -> ModelPrompt<'i> {
        ModelPrompt { tty: false, input }
    }

    /// 범위는 이번 복사분뿐이다 — 복사분 밖 사용자 파일은 치환·표시·모델 치환·토큰 판정 어디서도 보지 않는다(Python
    /// `test_substitution_scope_stays_copied_relpaths`·`test_mark_todos_scoped_to_copied_relpaths`·`test_token_present_scoped_to_copied_relpaths`·
    /// `test_substitute_model_token_scoped_to_copied`).
    #[test]
    fn channels_touch_only_copied_files() {
        let user_text = "user {{PROJECT_NAME}} {{PROTECTED_PATHS}} {{OPENCODE_PRO_MODEL}}\n";
        let (home, copied) = Home::new(&[("a.md", "name={{PROJECT_NAME}}\n{{PROTECTED_PATHS}}\nm={{OPENCODE_PRO_MODEL}}\n")]);
        home.write("user.md", user_text);
        let dest = home.pin();
        let subs = subs("P");
        assert_eq!(substitute_placeholders(&dest, &borrowed(&subs), &copied).unwrap(), 1);
        assert_eq!(fill_targets(&dest, &copied).unwrap(), ["{{PROTECTED_PATHS}}"]);
        assert_eq!(fill_targets(&dest, &["user.md".to_string()][..0]).unwrap(), Vec::<&str>::new());
        let (out, _, _) = memory_out();
        let resolved =
            resolve_opencode_model(&dest, &copied, Some("m/x"), None, not_tty(&mut &b""[..]), &mut no_listing, &out).unwrap();
        assert_eq!((resolved.path, resolved.changed), (ModelPath::Flag, 1));
        assert_eq!(run_manual_fill(&dest, &copied).unwrap(), FillReport::Marked { todos: vec!["{{PROTECTED_PATHS}}".into()] });
        assert_eq!(home.read("a.md"), format!("name=P\n{{{{PROTECTED_PATHS}}}}{TODO_MARKER}\nm=m/x\n"));
        assert_eq!(home.read("user.md"), user_text);
        let user_only = ["user.md".to_string()];
        assert_eq!(fill_targets(&dest, &[]).unwrap(), Vec::<&str>::new());
        assert_eq!(run_manual_fill(&dest, &[]).unwrap(), FillReport::NothingToFill);
        assert_eq!(home.read("user.md"), user_text, "{user_only:?}");
    }

    /// 대상 manifest 기준 치환 제외 — 새 방법론 문서도 빠진다(Python `test_substitute_excludes_new_methodology_doc_via_dest_manifest`).
    /// 소비 시점 토큰은 그 파일의 그 토큰만, engine.manifest 는 통째로 뺀다. 대상 manifest 가 없으면 `FileNotFoundError` 이고 아무
    /// 파일도 바꾸지 않는다(Python `test_sed_exclude_missing_manifest_floors_not_empty` 를 바꿔 옮김, C4).
    #[test]
    fn exclusion_comes_from_the_dest_manifest() {
        let text = "{{PROJECT_NAME}} {{DATE}}\n";
        let (home, mut copied) = Home::new(&[
            (".project_manager/wiki/pm_new.md", text),
            (".project_manager/wiki/pm_state.template.md", text),
            ("CLAUDE.md", text),
        ]);
        copied.push(MANIFEST_SELF_REL.to_string());
        let dest = home.pin();
        let subs = subs("P");
        assert_eq!(substitute_placeholders(&dest, &borrowed(&subs), &copied).unwrap(), 2);
        assert_eq!(home.read(".project_manager/wiki/pm_new.md"), text);
        assert_eq!(home.read(".project_manager/wiki/pm_state.template.md"), "P {{DATE}}\n");
        assert_eq!(home.read("CLAUDE.md"), "P 2026-12-11\n");
        assert_eq!(home.read(MANIFEST_SELF_REL), MANIFEST);
        assert_eq!(substitute_placeholders(&dest, &borrowed(&subs), &copied).unwrap(), 0, "두 번째 실행은 바뀐 파일 0");

        std::fs::remove_file(home.path(MANIFEST_SELF_REL)).unwrap();
        home.write("CLAUDE.md", text);
        let error = substitute_placeholders(&dest, &borrowed(&subs), &copied).unwrap_err();
        assert_eq!(error.kind, "OS 오류", "{error:?}");
        assert_eq!(home.read("CLAUDE.md"), text);
    }

    /// 네 판 출하 manifest 에서 얻은 제외는 방법론 문서 셋이고(Python `test_sed_exclude_floor_and_canonical_derivation` 를 바꿔 옮김),
    /// bare 등재 출하 파일의 운영 토큰은 모두 소유자가 하나다(설치가 건드리지 않거나 소비 시점 소유, Python
    /// `test_bare_registered_tokens_have_a_single_owner` 를 출하 파일 표로 바꿔 옮김).
    #[test]
    fn shipped_manifests_exclude_methodology_and_bare_tokens_have_owners() {
        let tokens: Vec<&str> = substitution_map("n", "d").iter().map(|(token, _)| *token).collect();
        let mut scanned = 0;
        for dir in registered_template_dirs() {
            let manifest = template_manifest(dir).unwrap();
            let exclude = sed_exclude_relpaths(&manifest);
            assert_eq!(
                exclude,
                [".project_manager/wiki/pm_playbook.md", ".project_manager/wiki/pm_principles.md", ".project_manager/wiki/pm_role.md"]
                    .map(String::from)
                    .into(),
                "{dir}"
            );
            for (entry, shipping) in manifest.iter().zip(entry_shipping(&manifest, false)) {
                let EntryShipping::Files(files) = shipping else { continue };
                if entry.render {
                    continue;
                }
                for (dest_rel, file) in files {
                    let Ok(text) = std::str::from_utf8(file.bytes) else { continue };
                    scanned += 1;
                    for token in &tokens {
                        let owned = !should_substitute(&dest_rel, &exclude) || consumption_time_tokens(&dest_rel).contains(token);
                        assert!(!text.contains(token) || owned, "[{dir}] {dest_rel} 의 {token} 이 소유자 없이 떠 있다");
                    }
                }
            }
        }
        assert!(scanned > 0);
    }

    /// 계획의 채우기·모델 토큰은 복사할 출하 바이트에서 본다(Python `test_plan_fill_targets_reads_source_files` 를 바꿔 옮김, U1-A).
    #[test]
    fn plans_read_shipped_bytes() {
        let action = |dir: &'static str, rel: &str| {
            let (dest, source) = crate::shipped::template_files(dir, pm_core::install_rules::Weight::Full)
                .unwrap()
                .into_iter()
                .find(|(dest, _)| dest == rel)
                .unwrap();
            CopyAction { rel: dest, tree: dir, source, backup_rel: None, existed: false, git_safe_skip: false }
        };
        let claude = [action("claude_code", "CLAUDE.md"), action("claude_code", ".project_manager/wiki/pm_role.local.md")];
        assert_eq!(plan_fill_targets(&claude), FREE_FORM_TOKENS);
        assert!(!plan_opencode_model_targets(&claude));
        assert!(plan_opencode_model_targets(&[action("opencode", ".opencode/agents/pm.md")]));
        assert!(plan_fill_targets(&[]).is_empty());
    }

    /// 채울 토큰은 자유서술 셋뿐이다 — 모델 토큰만 있으면 채울 것이 없다(Python `test_fill_auto_stub_opencode_excludes_model_token`).
    #[test]
    fn fill_targets_are_free_form_only() {
        let (home, copied) = Home::new(&[("pm.md", "model: \"{{OPENCODE_PRO_MODEL}}\"\n{{PROJECT_NAME}}\n")]);
        let dest = home.pin();
        assert!(fill_targets(&dest, &copied).unwrap().is_empty());
        assert_eq!(run_manual_fill(&dest, &copied).unwrap(), FillReport::NothingToFill);
        let (home, copied) = Home::new(&[("bin.dat", "\u{0}"), ("x.md", "{{USER_GATE_ITEMS}}")]);
        std::fs::write(home.path("bin.dat"), b"\xff\xfe{{PROTECTED_PATHS}}").unwrap();
        assert_eq!(fill_targets(&home.pin(), &copied).unwrap(), ["{{USER_GATE_ITEMS}}"], "UTF-8 아닌 파일은 대상이 아니다");
    }

    /// 모델 토큰이 없는 복사분은 `Inactive` 이고 목록을 조회하지 않는다(Python `test_resolve_inactive_when_token_absent`).
    #[test]
    fn model_resolution_is_inactive_without_the_token() {
        let (home, copied) = Home::new(&[("CLAUDE.md", "{{PROJECT_NAME}}\n")]);
        let (out, stdout, stderr) = memory_out();
        let mut calls = 0;
        let mut lister = || {
            calls += 1;
            no_listing()
        };
        let resolved = resolve_opencode_model(&home.pin(), &copied, None, None, not_tty(&mut &b""[..]), &mut lister, &out).unwrap();
        assert_eq!(resolved.path, ModelPath::Inactive);
        assert_eq!(calls, 0);
        assert_eq!((stdout.text(), stderr.text()), (String::new(), String::new()));
    }

    /// 대화형 고르기는 목록과 개행 없는 입력 안내를 표준 출력에 쓰고 한 줄을 읽는다. UTF-8 이 아닌 입력은 엔진 오류다.
    #[test]
    fn interactive_choice_writes_prompt_and_reads_a_line() {
        let (home, copied) = Home::new(&[("pm.md", "model: \"{{OPENCODE_PRO_MODEL}}\"\r\n")]);
        let dest = home.pin();
        let (out, stdout, _) = memory_out();
        let mut input: &[u8] = b"2\n";
        let resolved = resolve_opencode_model(&dest, &copied, None, None, ModelPrompt { tty: true, input: &mut input }, &mut no_listing, &out).unwrap();
        assert_eq!((resolved.path, resolved.model.as_deref()), (ModelPath::Interactive, Some("m/two")));
        assert_eq!(stdout.text(), "opencode 가용 모델 ({{OPENCODE_PRO_MODEL}} 에 쓸 모델 선택):\n  1) m/one\n  2) m/two\n  번호 입력 (1-2, 빈 입력 = 건너뜀): ");
        assert_eq!(home.read("pm.md"), "model: \"m/two\"\r\n", "CRLF 그대로");

        let (home, copied) = Home::new(&[("pm.md", "{{OPENCODE_PRO_MODEL}}\n")]);
        let mut input: &[u8] = b"\xff\n";
        let error =
            resolve_opencode_model(&home.pin(), &copied, None, None, ModelPrompt { tty: true, input: &mut input }, &mut no_listing, &memory_out().0)
                .unwrap_err();
        assert_eq!(error.kind, "UTF-8 오류");
        assert_eq!(home.read("pm.md"), "{{OPENCODE_PRO_MODEL}}\n");
    }

    /// 읽을 때마다 OS 오류 9 를 내는 입력.
    struct FailingInput;

    impl std::io::Read for FailingInput {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from_raw_os_error(BAD_FD))
        }
    }

    impl BufRead for FailingInput {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            Err(std::io::Error::from_raw_os_error(BAD_FD))
        }
        fn consume(&mut self, _amount: usize) {}
    }

    const BAD_FD: i32 = 9;

    /// 모델 번호 입력 읽기 실패는 OS 오류 글 꼴(`Bad file descriptor (os error 9)`, Windows 는 그 번호의 시스템 글)의 엔진 오류이고 파일은
    /// 그대로다(F-007).
    #[test]
    fn prompt_read_failure_reports_errno() {
        let (home, copied) = Home::new(&[("pm.md", "{{OPENCODE_PRO_MODEL}}\n")]);
        let mut input = FailingInput;
        let error =
            resolve_opencode_model(&home.pin(), &copied, None, None, ModelPrompt { tty: true, input: &mut input }, &mut no_listing, &memory_out().0)
                .unwrap_err();
        let expected = os_error_text(&std::io::Error::from_raw_os_error(BAD_FD));
        assert_eq!(error.detail, expected);
        if cfg!(windows) {
            assert!(error.detail.contains(" (os error 9)"), "{error:?}");
        } else {
            assert_eq!((error.kind.as_str(), error.detail.as_str()), ("OS 오류", "Bad file descriptor (os error 9)"));
        }
        assert_eq!(home.read("pm.md"), "{{OPENCODE_PRO_MODEL}}\n");
    }

    /// 깨진 링크로 바꿔도 안전한 자리를 만든다(unix 링크).
    #[cfg(unix)]
    fn swap_to_link(home: &Home, rel: &str) {
        std::fs::remove_file(home.path(rel)).unwrap();
        std::os::unix::fs::symlink(&home.outside, home.path(rel)).unwrap();
    }

    /// 다섯 채널(치환, 모델 토큰 판정·치환, 자유서술 토큰 판정, TODO 표시)은 링크로 바뀐 복사분을 따라가지 않고 엔진 오류로 멈춘다.
    /// 밖 파일은 그대로다(D7, Python `test_substitute_channel_refuses_swapped_copied_file`·
    /// `test_model_token_channel_refuses_swapped_copied_file`·`test_manual_fill_channel_refuses_swapped_copied_file`·
    /// `test_token_scan_reports_swapped_file_instead_of_judging_absent` 를 바꿔 옮김).
    #[cfg(unix)]
    #[test]
    fn swapped_copies_stop_every_channel() {
        type Channel = fn(&DestRoot, &[String]) -> Result<(), EngineError>;
        let channels: [(&str, Channel); 5] = [
            ("치환", |dest, copied| substitute_placeholders(dest, &[("{{PROJECT_NAME}}", "P")], copied).map(drop)),
            ("모델 판정", |dest, copied| {
                resolve_opencode_model(dest, copied, None, None, not_tty(&mut &b""[..]), &mut no_listing, &memory_out().0).map(drop)
            }),
            ("모델 치환", |dest, copied| substitute_model_token(dest, "m/x", copied).map(drop)),
            ("토큰 판정", |dest, copied| fill_targets(dest, copied).map(drop)),
            ("표시", |dest, copied| mark_todos(dest, &FREE_FORM_TOKENS, copied).map(drop)),
        ];
        for (name, channel) in channels {
            let (home, copied) = Home::new(&[("a.md", "{{PROJECT_NAME}}\n"), ("b.md", "{{PROTECTED_PATHS}}\n")]);
            swap_to_link(&home, "b.md");
            let error = channel(&home.pin(), &copied).unwrap_err();
            assert_eq!(error.kind, "UnsafeDestPathError", "{name}: {error:?}");
            assert_eq!(home.outside_text(), OUTSIDE, "{name}");
        }
    }

    /// 사라진 복사분(미리 지움)과 폴더로 바뀐 복사분도 엔진 오류다(D7·R6-02 결정, Python `test_copied_scope_absence_is_loud_not_silent`·
    /// `test_copied_scope_shape_change_is_reported_as_swapped`·`test_substitute_channel_reports_read_time_deletion` 을 바꿔 옮김). 앞
    /// 파일은 바뀌었고(성분 차례), 멈춘 파일 뒤는 그대로다. 임시 파일이 남지 않는다.
    #[test]
    fn vanished_or_reshaped_copies_are_errors() {
        let text = "{{PROJECT_NAME}} {{USER_GATE_ITEMS}}\n";
        let (home, copied) = Home::new(&[("a.md", text), ("b.md", text), ("c.md", text)]);
        std::fs::remove_file(home.path("b.md")).unwrap();
        let dest = home.pin();
        let subs = subs("P");
        let error = substitute_placeholders(&dest, &borrowed(&subs), &copied).unwrap_err();
        assert_eq!(error.kind, "OS 오류", "{error:?}");
        assert_eq!((home.read("a.md"), home.read("c.md")), (format!("P {{{{USER_GATE_ITEMS}}}}\n"), text.to_string()));
        assert_eq!(home.names(""), [".project_manager", "a.md", "c.md", "outside.md"].map(String::from)[..3].to_vec());
        assert_eq!(run_manual_fill(&dest, &copied).unwrap_err().kind, "OS 오류");
        std::fs::create_dir(home.path("b.md")).unwrap();
        for error in [fill_targets(&dest, &copied).unwrap_err(), substitute_placeholders(&dest, &borrowed(&subs), &copied).unwrap_err()] {
            assert_eq!(error.kind, "UnsafeDestPathError", "{error:?}");
        }
        assert_eq!(home.read("c.md"), text);
    }

    /// 읽기 권한이 없는 복사분은 건너뛰지 않고 엔진 오류다(D8). 쓰기만 막힌 복사분은 쓰기 열기에서 멈추고 내용이 그대로다.
    #[cfg(unix)]
    #[test]
    fn unreadable_or_unwritable_copies_are_errors() {
        use std::os::unix::fs::PermissionsExt;
        let set = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        let text = "{{PROJECT_NAME}}\n";
        let (home, copied) = Home::new(&[("a.md", text)]);
        let dest = home.pin();
        set(&home.path("a.md"), 0o000);
        if std::fs::read(home.path("a.md")).is_ok() {
            set(&home.path("a.md"), 0o644);
            return; // 관리자 권한에서는 권한 비트가 막지 않는다.
        }
        let subs = subs("P");
        assert_eq!(substitute_placeholders(&dest, &borrowed(&subs), &copied).unwrap_err().kind, "OS 오류");
        assert_eq!(fill_targets(&dest, &copied).unwrap_err().kind, "OS 오류");
        set(&home.path("a.md"), 0o444);
        assert_eq!(substitute_placeholders(&dest, &borrowed(&subs), &copied).unwrap_err().kind, "OS 오류");
        set(&home.path("a.md"), 0o644);
        assert_eq!(home.read("a.md"), text);
    }

    /// 채우기 argv 는 여러 줄 값을 싣지 않고(프롬프트는 표준 입력·파일), 모르는 하네스는 `ValueError` 다(Python
    /// `test_fill_argv_carries_no_multiline_value`·`test_build_runner_argv_unknown_harness_fail_loud`).
    #[test]
    fn argv_has_no_multiline_value_and_rejects_unknown_harness() {
        for harness in fill_capable_harnesses() {
            let argv = fill_argv(harness, "/d", Some("/d/p.md")).unwrap();
            assert!(argv.iter().all(|word| !word.contains('\n')), "{argv:?}");
            assert_eq!(argv[0], harness);
        }
        assert_eq!(fill_argv("agy", "/d", None).unwrap().join(" "), "agy --input-format stream-json --output-format stream-json");
        let error = fill_argv("gemini", "/d", None).unwrap_err();
        assert_eq!(error.kind, "값 오류");
        assert!(error.detail.contains("미지원 fill harness 'gemini' — 지원: claude·opencode·codex·agy."), "{error:?}");
        assert_eq!(fill_argv("opencode", "/d", None).unwrap_err().kind, "값 오류");
    }

    /// 시험용 시계(고정 현지 시각).
    struct FixedClock;

    impl Clock for FixedClock {
        fn now(&self) -> crate::clock::UtcInstant {
            crate::clock::UtcInstant { secs: 1_765_430_000, micros: 0 }
        }
        fn local_offset(&self, _at: crate::clock::UtcInstant) -> Result<i32, EngineError> {
            Ok(9 * 3600)
        }
    }

    fn auto_fill<'a>(dest: &'a DestRoot, base: &'a Path, copied: &'a [String], env: &'a Env, harness: &'static str) -> AutoFill<'a> {
        AutoFill { dest, harness, copied, env, base, clock: Arc::new(crate::process::SystemClock), wall: &FixedClock, interrupt: None }
    }

    /// 깨진 local.conf 시간 값·폴더인 local.conf·깨진 환경 값은 띄우기·프롬프트 파일 전에 엔진 오류다(R4-05 D11·D12, D11, Python
    /// `test_fill_profile_failure_is_soft_and_stage_specific` 를 바꿔 옮김). 상한 줄도 raw 도 남지 않는다. 모르는 하네스도 같다.
    #[test]
    fn broken_limits_stop_before_any_file() {
        // 폴더인 local.conf 의 오류 종류는 OS 가 정한다(Linux `IsADirectoryError`, Windows 는 오류 5 `PermissionError`). 기대값은 그
        // 폴더를 파일로 읽은 OS 오류에서 제품과 같은 이름 짓기로 얻는다.
        const DIR: &str = "DIR";
        let cases: [(&str, Option<&str>, &str, &str); 4] = [
            ("harness.opencode.wall_timeout=abc\n", None, "opencode", "HarnessContractError"),
            ("", Some("bogus"), "opencode", "HarnessContractError"),
            (DIR, None, "claude", ""),
            ("", None, "gemini", "값 오류"),
        ];
        for (conf, first_event, harness, kind) in cases {
            let (home, copied) = Home::new(&[("x.md", "{{PROTECTED_PATHS}}\n")]);
            let mut kind = kind.to_string();
            if conf == DIR {
                let conf_path = home.path(".project_manager/local.conf");
                std::fs::create_dir_all(&conf_path).unwrap();
                kind = OS_ERROR_KIND.to_string();
            } else if !conf.is_empty() {
                home.write(".project_manager/local.conf", conf);
            }
            let mut pairs = vec![("PATH".to_string(), String::new())];
            if let Some(value) = first_event {
                pairs.push(("PM_OC_FIRST_EVENT_TIMEOUT".to_string(), value.to_string()));
            }
            let env = Env::from_pairs(pairs);
            let dest = home.pin();
            let (out, _, stderr) = memory_out();
            let fill = AutoFill { harness, ..auto_fill(&dest, &home.root, &copied, &env, "claude") };
            let error = run_auto_fill(&fill, &out).unwrap_err();
            assert_eq!(error.kind, kind, "{conf:?} {first_event:?}: {error:?}");
            assert_eq!(stderr.text(), "", "상한 줄도 쓰지 않는다");
            assert!(home.names(FILL_DIR).is_empty(), "{:?}", home.names(FILL_DIR));
            assert_eq!(home.read("x.md"), "{{PROTECTED_PATHS}}\n");
            if harness == "opencode" {
                let advisory = fill_harness_cap_advisory(harness, &home.root, &env).unwrap_err();
                assert_eq!(advisory.kind, kind, "상한 안내도 같은 값에서 멈춘다");
            }
        }
    }

    /// 채울 토큰이 없으면 하네스를 띄우지 않고 `NothingToFill` 이다(PATH 가 비어 있어도).
    #[test]
    fn auto_fill_without_tokens_launches_nothing() {
        let (home, copied) = Home::new(&[("x.md", "{{PROJECT_NAME}}\n")]);
        let env = Env::from_pairs([("PATH", "")]);
        let dest = home.pin();
        let (out, _, stderr) = memory_out();
        assert_eq!(run_auto_fill(&auto_fill(&dest, &home.root, &copied, &env, "codex"), &out).unwrap(), FillReport::NothingToFill);
        assert_eq!(stderr.text(), "");
    }

    /// 실행 파일이 없으면 채우기 실패 — raw 파일(폴더 0700, 파일 0600)에 Python 과 같은 원문을 남기고 `Failed`, 프롬프트 파일은
    /// 남지 않는다(Python `test_fill_spawn_missing_file_is_binary_diagnostic`, `test_fill_runner_failure_saves_complete_private_raw` 의
    /// 권한 부분).
    #[test]
    fn missing_binary_is_a_fill_failure_with_private_raw() {
        let (home, copied) = Home::new(&[("x.md", "{{USER_GATE_ITEMS}}\n")]);
        let env = Env::from_pairs([("PATH", home.root.join("nobin").into_os_string())]);
        let dest = home.pin();
        let (out, _, stderr) = memory_out();
        let report = run_auto_fill(&auto_fill(&dest, &home.root, &copied, &env, "opencode"), &out).unwrap();
        let FillReport::Failed { harness, argv, raw_shown } = &report else { panic!("{report:?}") };
        assert_eq!((*harness, argv[0].as_str(), argv[3].as_str()), ("opencode", "opencode", "--file"));
        assert!(raw_shown.starts_with(&os_relative(&format!("{FILL_DIR}/pm_import_fill_opencode_20251211_"))), "{raw_shown}");
        let names = home.names(FILL_DIR);
        assert_eq!(names.len(), 1, "프롬프트 파일이 남았다: {names:?}");
        assert_eq!(std::fs::read_to_string(home.root.join(raw_shown)).unwrap(), "[하니스 명령 'opencode' 를 찾을 수 없음 — 설치/PATH 확인]");
        assert!(stderr.text().starts_with("[fill auto] 실행 상한: idle=5400초 · wall=14400초 (중단: Ctrl-C)\n"), "{}", stderr.text());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(home.path(FILL_DIR)), 0o700);
            assert_eq!(mode(home.root.join(raw_shown)), 0o600);
        }
        assert_eq!(home.read("x.md"), "{{USER_GATE_ITEMS}}\n", "회신을 파일에 쓰지 않는다");
    }

    /// raw 자리가 막히면(폴더 자리가 파일) 채우기 실패를 값으로 남기지 못하고 엔진 오류다(Python
    /// `test_fill_runner_failure_exposes_full_output_if_raw_save_fails`).
    #[test]
    fn blocked_raw_place_is_an_engine_error() {
        let (home, copied) = Home::new(&[("x.md", "{{USER_GATE_ITEMS}}\n")]);
        home.write(FILL_DIR, "not a folder");
        let env = Env::from_pairs([("PATH", home.root.join("nobin").into_os_string())]);
        let dest = home.pin();
        let error = run_auto_fill(&auto_fill(&dest, &home.root, &copied, &env, "claude"), &memory_out().0).unwrap_err();
        assert_eq!(error.kind, "UnsafeDestPathError", "{error:?}");
        assert_eq!(home.read(FILL_DIR), "not a folder");
    }

    /// raw 폴더의 조상이 밖을 가리키는 링크면 따라가지 않고 엔진 오류이고 밖은 그대로다(Python
    /// `test_fill_failure_raw_rejects_symlink_component_without_touching_target`).
    #[cfg(unix)]
    #[test]
    fn raw_folder_link_ancestor_is_refused() {
        let (home, copied) = Home::new(&[("x.md", "{{USER_GATE_ITEMS}}\n")]);
        let outside_dir = home.outside.parent().unwrap().join("outside_local");
        std::fs::create_dir(&outside_dir).unwrap();
        std::os::unix::fs::symlink(&outside_dir, home.path(".project_manager/.local")).unwrap();
        let env = Env::from_pairs([("PATH", home.root.join("nobin").into_os_string())]);
        let dest = home.pin();
        let error = run_auto_fill(&auto_fill(&dest, &home.root, &copied, &env, "codex"), &memory_out().0).unwrap_err();
        assert_eq!(error.kind, "UnsafeDestPathError", "{error:?}");
        assert_eq!(std::fs::read_dir(&outside_dir).unwrap().count(), 0, "밖 폴더에 썼다");
    }

    /// 스텁 — 없으면 만들고(910바이트), 있으면(끊긴 링크 포함) 보존한다. 조상이 밖 링크면 엔진 오류이고 밖에 만들지 않는다(D9,
    /// Python `test_playbook_stub_does_not_follow_a_swapped_ancestor` 를 바꿔 옮김).
    #[test]
    fn playbook_stub_created_preserved_or_refused() {
        let (home, _) = Home::new(&[]);
        let dest = home.pin();
        assert_eq!(ensure_playbook_local_stub(&dest).unwrap(), StubStatus::Created);
        assert_eq!(home.read(PLAYBOOK_LOCAL_RELPATH), PLAYBOOK_LOCAL_STUB);
        home.write(PLAYBOOK_LOCAL_RELPATH, "mine\n");
        assert_eq!(ensure_playbook_local_stub(&dest).unwrap(), StubStatus::Preserved);
        assert_eq!(home.read(PLAYBOOK_LOCAL_RELPATH), "mine\n");
        #[cfg(unix)]
        {
            std::fs::remove_file(home.path(PLAYBOOK_LOCAL_RELPATH)).unwrap();
            std::os::unix::fs::symlink(home.root.join("missing"), home.path(PLAYBOOK_LOCAL_RELPATH)).unwrap();
            assert_eq!(ensure_playbook_local_stub(&dest).unwrap(), StubStatus::Preserved);
            let (home, _) = Home::new(&[]);
            let outside_wiki = home.outside.parent().unwrap().join("outside_wiki");
            std::fs::create_dir(&outside_wiki).unwrap();
            std::fs::create_dir_all(home.path(".project_manager")).unwrap();
            std::os::unix::fs::symlink(&outside_wiki, home.path(".project_manager/wiki")).unwrap();
            let error = ensure_playbook_local_stub(&home.pin()).unwrap_err();
            assert_eq!(error.kind, "UnsafeDestPathError", "{error:?}");
            assert_eq!(std::fs::read_dir(&outside_wiki).unwrap().count(), 0);
        }
    }

    fn completed(returncode: i32, stdout: &str, stderr: &str) -> Result<Completed, WatchdogError> {
        Ok(Completed { argv: vec!["x".into()], returncode, stdout: stdout.into(), stderr: stderr.into(), silence: None })
    }

    fn failure(failure: WatchdogFailure, cleanup: Option<&str>) -> Result<Completed, WatchdogError> {
        Err(WatchdogError::new(failure, "part".into(), String::new(), cleanup.map(str::to_string), vec!["x".into()]))
    }

    /// 끝 가르기 — 엔진 쪽 실패(정리 실패, 다른 끝 뒤 정리 실패, 파이프·상태 읽기, 작업 폴더·스레드·빈 argv, 시간 값, Ctrl+C)는 값이
    /// 아니라 엔진 오류다(D12·D14). 회신이 비거나 판독되지 않으면 채우기 실패(D1~D4), 정상 끝 stderr 는 회신에 넣지 않는다(D15).
    #[test]
    fn classify_separates_engine_failures_from_fill_failures() {
        let io = || std::io::Error::from(std::io::ErrorKind::NotFound);
        let engine_cases = [
            (failure(WatchdogFailure::Cleanup("kill 실패".into()), None), "ProcessCleanupError"),
            (failure(WatchdogFailure::Timeout { axis: TimeoutAxis::Wall, threshold: 2.0, silence: None }, Some("정리 실패")), "WallTimeoutExpired"),
            (failure(WatchdogFailure::Io("pipe".into()), None), "OS 오류"),
            (failure(WatchdogFailure::Launch(LaunchError::Cwd { cwd: PathBuf::from("/x"), error: io() }), None), "OS 오류"),
            (failure(WatchdogFailure::Launch(LaunchError::Thread(io())), None), "OS 오류"),
            (failure(WatchdogFailure::Launch(LaunchError::Empty), None), "값 오류"),
            (failure(WatchdogFailure::Interrupted, None), "중단"),
        ];
        for (run, kind) in engine_cases {
            assert_eq!(classify_fill_run("claude", run).unwrap_err().kind, kind);
        }
        let failed = |run| match classify_fill_run("codex", run).unwrap() {
            FillOutcome::Failed(text) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(failed(completed(3, "partial-out\n", "err-line\n")), "partial-out\n\n[stderr]\nerr-line\n");
        assert!(failed(completed(0, "", "")).starts_with(NO_REPLY_HEAD));
        assert!(failed(completed(0, "{not json", "")).contains("{not json"));
        let blank_last = "{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"A\"}}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"  \"}}\n";
        assert!(failed(completed(0, blank_last, "")).starts_with(NO_REPLY_HEAD), "D4");
        assert_eq!(classify_fill_run("claude", completed(0, "제안\n", "warn\n")).unwrap(), FillOutcome::Reply("제안\n".into()));
        assert!(matches!(classify_fill_run("opencode", completed(0, "{\"result\": \"x\"}", "")).unwrap(), FillOutcome::Failed(_)), "D3");
        let agy = |fields: &str| classify_fill_run("agy", completed(0, &format!("{{\"event\":\"result\",\"result\":{{\"status\":\"SUCCESS\",{fields}}}}}\n"), "")).unwrap();
        assert_eq!(agy(r#""response":"제안""#), FillOutcome::Reply("제안".into()));
        for none in [r#""response":"""#, r#""response":"제안","denied_actions":[{"action":"mcp"}]"#] {
            assert!(matches!(agy(none), FillOutcome::Failed(_)), "{none}");
        }
    }

    /// Ctrl+C — 감시 중 깃발이 서면 트리를 끊고 `KeyboardInterrupt` 엔진 오류다. 프롬프트 파일·raw 는 남지 않고 TODO 표시도 없다(D14).
    #[test]
    fn interrupt_removes_prompt_and_leaves_no_raw() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (home, copied) = Home::new(&[("x.md", "{{USER_GATE_ITEMS}}\n")]);
        let bin = home.root.parent().unwrap().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        if cfg!(windows) {
            std::fs::write(bin.join("opencode.cmd"), "@echo off\r\nping -n 30 127.0.0.1 >nul\r\n").unwrap();
        } else {
            crate::fake_exec::write_executable(&bin.join("opencode"), &format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n", bin.join("pid").display()));
        }
        let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = Env::capture()
            .iter()
            .filter(|(name, _)| pm_core::delegate_run_rules::REQUIRED_CHILD_ENV_KEYS_WINDOWS[1..].iter().any(|key| name.eq_ignore_ascii_case(key)) || name.eq_ignore_ascii_case("PATHEXT"))
            .filter(|_| cfg!(windows))
            .map(|(name, value)| (name.to_os_string(), value.to_os_string()))
            .collect();
        // 시스템 폴더만 더한다(실제 하네스가 든 사용자 폴더는 넣지 않는다). Windows 는 `ping` 이 System32 에 있다.
        let system = match std::env::var_os("SystemRoot") {
            Some(root) if cfg!(windows) => format!(";{}", Path::new(&root).join("System32").display()),
            _ => ":/usr/bin:/bin".to_string(),
        };
        pairs.push(("PATH".into(), format!("{}{system}", bin.display()).into()));
        let env = Env::from_pairs(pairs);
        let dest = home.pin();
        let flag = Arc::new(AtomicBool::new(false));
        let guard = InterruptGuard::with_flag(Arc::clone(&flag));
        let setter = {
            let flag = Arc::clone(&flag);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(500));
                flag.store(true, Ordering::SeqCst);
            })
        };
        let fill = AutoFill { interrupt: Some(&guard), ..auto_fill(&dest, &home.root, &copied, &env, "opencode") };
        let error = run_auto_fill(&fill, &memory_out().0).unwrap_err();
        setter.join().unwrap();
        assert_eq!(error.kind, "중단", "{error:?}");
        assert!(home.names(FILL_DIR).is_empty(), "{:?}", home.names(FILL_DIR));
        assert_eq!(home.read("x.md"), "{{USER_GATE_ITEMS}}\n");
        #[cfg(unix)]
        {
            let pid = std::fs::read_to_string(bin.join("pid")).unwrap();
            let state = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().unwrap();
            let state = String::from_utf8_lossy(&state.stdout);
            assert!(state.trim().is_empty() || state.trim().starts_with('Z'), "하네스가 남았다: {pid}");
        }
    }

    /// 실행 파일 찾기 — 등록 하네스만, PATH 에 없으면 없음(Python `test_harness_binary_available_is_the_launch_lookup` 의 모르는 이름).
    #[test]
    fn binary_lookup_rejects_unregistered_names() {
        let env = Env::from_pairs([("PATH", "")]);
        let base = std::env::temp_dir();
        assert!(!harness_binary_available("claude", &env, &base).unwrap());
        assert_eq!(harness_binary_available("gemini", &env, &base).unwrap_err().kind, "값 오류");
        assert!(installed_harnesses(&env, &base).unwrap().is_empty());
    }
}
