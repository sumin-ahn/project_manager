//! 리뷰 지적의 확인 명령 실행 (Python `infra/review_command.py` 의 `run_pm_review_confirmation_command`).
//!
//! 명령은 금지 토큰 거절 → POSIX `shlex.split` → 셸 없이 띄움(작업 폴더 = 저장소 뿌리, 환경은 다른 검증 명령과 같은 `run_env`)이다. 시간 초과는
//! 프로세스 트리째 끊는다(D9). 띄우기 실패와 시간 초과는 `unresolved` 관측으로 남긴다(통과로 접지 않는다).

use crate::ctx::Ctx;
use crate::fs::os_error_text;
use crate::process::{run_captured, CaptureError, Captured, ExecSearch, InterruptGuard, LaunchError, SpawnSpec, SystemClock, INTERRUPTED_TYPE_NAME, KILL_GRACE};
use crate::shell_run::run_env;
use pm_core::exit::EngineError;
use pm_core::review::{
    assert_verify_command_shape, expected_match, MachineConfirmation, ReviewError, ReviewErrorCode, PM_REVIEW_CONFIRMATION_RESOLVED,
    PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND,
};
use pm_core::review_state::VerifyTemplate;
use pm_core::review_contract::pm_review_observed_excerpt;
use pm_core::shell_policy::shlex_split;
use pm_pycompat::pyfmt::py_repr_str;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// `PM_REVIEW_CONFIRMATION_COMMAND_TIMEOUT_SEC`(R4-02 에서 받은 값) — 확인 명령 한 번의 시간 상한.
pub const PM_REVIEW_CONFIRMATION_COMMAND_TIMEOUT: Duration = Duration::from_secs(1800);
/// 기대값이 관측되지 않은 상태 글.
pub const CONFIRMATION_UNRESOLVED: &str = "unresolved";
const CONFIRMATION_FIELD: &str = "confirmation.command";

/// 확인 한 번의 결과 — `status` 는 `resolved`·`unresolved`, `observed` 는 `rc=<N>\n<발췌>` 또는 실행 실패 글.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmationRun {
    pub status: &'static str,
    pub observed: String,
}

/// 확인을 시작하지 못한 실패 — 모양 거절과 나누기 실패(Python `PMReviewError`·`ValueError` 글), 엔진 오류.
#[derive(Debug)]
pub enum ConfirmationError {
    Refused(String),
    Engine(EngineError),
}

impl From<EngineError> for ConfirmationError {
    fn from(error: EngineError) -> Self {
        ConfirmationError::Engine(error)
    }
}

/// 실행 한 번의 끝 — 기대값과 무관한 몫(같은 명령의 다른 행이 함께 쓴다).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Finished { returncode: i32, output: String },
    TimedOut(u64),
    LaunchFailed(String),
}

impl Outcome {
    fn judged(&self, expected: &str) -> ConfirmationRun {
        match self {
            Outcome::TimedOut(seconds) => ConfirmationRun { status: CONFIRMATION_UNRESOLVED, observed: format!("rc=timeout({seconds}s)") },
            Outcome::LaunchFailed(text) => ConfirmationRun { status: CONFIRMATION_UNRESOLVED, observed: format!("rc=실행 실패({text})") },
            Outcome::Finished { returncode, output } => {
                let resolved = *returncode == 0 && expected_match(expected, output).is_some();
                ConfirmationRun {
                    status: if resolved { PM_REVIEW_CONFIRMATION_RESOLVED } else { CONFIRMATION_UNRESOLVED },
                    observed: format!("rc={returncode}\n{}", pm_review_observed_excerpt(output, expected)),
                }
            }
        }
    }
}

/// 자식을 띄워 끝까지 기다리는 자리(시험은 바꿔 끼운다).
type Spawn<'a> = dyn Fn(&SpawnSpec, &ExecSearch, Duration) -> Result<Captured, CaptureError> + 'a;

/// 글 모드 출력(깨진 바이트는 U+FFFD, 줄 끝 `\r\n`·`\r` 은 `\n`).
fn text_of(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes).into_owned();
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text }
}

/// 띄우기 실패의 `<분류 이름>: <글>`.
fn launch_failure_text(error: &LaunchError) -> Option<String> {
    match error {
        LaunchError::NotFound { name } => Some(format!("OS 오류: {name} 실행 파일을 찾지 못했다")),
        LaunchError::Cwd { .. } | LaunchError::Exec { .. } => Some(format!("{}: {error}", error.type_name())),
        LaunchError::Empty | LaunchError::Nul { .. } | LaunchError::Thread(_) | LaunchError::Tree { .. } => None,
    }
}

fn split_argv(command: &str) -> Result<Vec<String>, ConfirmationError> {
    assert_verify_command_shape(command, CONFIRMATION_FIELD).map_err(|error| ConfirmationError::Refused(error.message))?;
    let argv = shlex_split(command).map_err(|error| ConfirmationError::Refused(error.to_string()))?;
    if argv.is_empty() {
        return Err(ConfirmationError::Refused(format!("확인 커맨드가 비어 있습니다: {}", py_repr_str(command))));
    }
    Ok(argv)
}

fn run_once(ctx: &Ctx, spawn: &Spawn, argv: Vec<String>, cwd: &Path, timeout: Duration) -> Result<Outcome, ConfirmationError> {
    let pathext = ctx.env.get("PATHEXT")?;
    let search = ExecSearch { path: ctx.env.get_os("PATH"), pathext, base: ctx.cwd };
    let spec = SpawnSpec { argv, cwd: Some(cwd.to_path_buf()), env: run_env(ctx), stdin: None, grace: KILL_GRACE };
    let outcome = match spawn(&spec, &search, timeout) {
        Ok(captured) => {
            let mut output = text_of(&captured.stdout);
            output.push_str(&text_of(&captured.stderr));
            Outcome::Finished { returncode: captured.returncode, output }
        }
        Err(CaptureError::TimedOut) => Outcome::TimedOut(timeout.as_secs()),
        Err(CaptureError::Launch(error)) => match launch_failure_text(&error) {
            Some(text) => Outcome::LaunchFailed(text),
            None if matches!(error, LaunchError::Nul { .. }) => return Err(ConfirmationError::Refused(error.to_string())),
            None => return Err(EngineError::new(error.type_name(), error.to_string()).into()),
        },
        Err(CaptureError::Cleanup(message)) => return Err(EngineError::new("ProcessCleanupError", message).into()),
        Err(CaptureError::Io(message)) => return Err(EngineError::new("OS 오류", message).into()),
        Err(CaptureError::Interrupted) => return Err(EngineError::new(INTERRUPTED_TYPE_NAME, "").into()),
    };
    // 확인 명령이 저장소를 바꿨을 수 있다 — 기억한 git 읽기 값을 버린다.
    ctx.git.forget_remembered();
    Ok(outcome)
}

/// 실제 실행 — 실행 동안 Ctrl+C 처리기를 건다.
fn spawn_real(spec: &SpawnSpec, search: &ExecSearch, timeout: Duration) -> Result<Captured, CaptureError> {
    let guard = InterruptGuard::install().map_err(|error| CaptureError::Io(os_error_text(&error)))?;
    run_captured(spec, search, timeout, Arc::new(SystemClock), Some(&guard))
}

/// `run_pm_review_confirmation_command(command, cwd=, expected=, timeout=)` — 확인 명령 한 번.
pub fn run_pm_review_confirmation_command(ctx: &Ctx, command: &str, cwd: &Path, expected: &str, timeout: Duration)
    -> Result<ConfirmationRun, ConfirmationError> {
    run_confirmation_with(ctx, &spawn_real, command, cwd, expected, timeout)
}

fn run_confirmation_with(ctx: &Ctx, spawn: &Spawn, command: &str, cwd: &Path, expected: &str, timeout: Duration)
    -> Result<ConfirmationRun, ConfirmationError> {
    let argv = split_argv(command)?;
    Ok(run_once(ctx, spawn, argv, cwd, timeout)?.judged(expected))
}

/// `run_pm_review_confirmations` 의 실패 — 명령 모양 거절(Python `PMReviewError` malformed), 나누기 실패(Python `ValueError` 글),
/// 엔진 오류.
#[derive(Debug)]
pub enum ConfirmationsError {
    Review(ReviewError),
    Refused(String),
    Engine(EngineError),
}

impl From<EngineError> for ConfirmationsError {
    fn from(error: EngineError) -> Self {
        ConfirmationsError::Engine(error)
    }
}

/// `run_pm_review_confirmations(template, cwd=)` — 기계 확인 행마다 확인 명령을 한 번씩(시간 상한 1,800초) 돌리고, PM 소유 행은
/// 실행 없이 `resolved` 로 만든다. source round 오름차순(같은 round 는 들어온 차례: 기계 행 다음 PM 소유 행). R4-08 판처럼 같은
/// 명령이라도 행마다 따로 돈다(Python 과 같음). Ctrl+C 처리기는 실행기가 실행마다 건다(겹쳐 걸기).
pub fn run_pm_review_confirmations(ctx: &Ctx, template: &VerifyTemplate, cwd: &Path) -> Result<Vec<(u64, MachineConfirmation)>, ConfirmationsError> {
    run_confirmations_with(ctx, &spawn_real, template, cwd)
}

fn run_confirmations_with(ctx: &Ctx, spawn: &Spawn, template: &VerifyTemplate, cwd: &Path) -> Result<Vec<(u64, MachineConfirmation)>, ConfirmationsError> {
    let mut rows = Vec::new();
    for (source_round, row) in &template.machine_rows {
        assert_verify_command_shape(&row.command, CONFIRMATION_FIELD).map_err(ConfirmationsError::Review)?;
        let argv = shlex_split(&row.command).map_err(|error| ConfirmationsError::Refused(error.to_string()))?;
        if argv.is_empty() {
            return Err(ConfirmationsError::Review(ReviewError {
                code: ReviewErrorCode::Malformed,
                message: format!("확인 커맨드가 비어 있습니다: {}", py_repr_str(&row.command)),
                channels: Vec::new(),
                json_too_deep: false,
            }));
        }
        let run = match run_confirmation_with(ctx, spawn, &row.command, cwd, &row.expected, PM_REVIEW_CONFIRMATION_COMMAND_TIMEOUT) {
            Ok(run) => run,
            Err(ConfirmationError::Refused(text)) => return Err(ConfirmationsError::Refused(text)),
            Err(ConfirmationError::Engine(error)) => return Err(error.into()),
        };
        rows.push((*source_round, MachineConfirmation { id: row.id.clone(), status: run.status.to_string(), command: row.command.clone(), observed: run.observed, round: *source_round }));
    }
    for (source_round, row) in &template.pm_owned_rows {
        rows.push((*source_round, MachineConfirmation {
            id: row.id.clone(),
            status: PM_REVIEW_CONFIRMATION_RESOLVED.to_string(),
            command: PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND.to_string(),
            observed: row.expected.clone(),
            round: *source_round,
        }));
    }
    rows.sort_by_key(|(source_round, _)| *source_round);
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock as WallClock;
    use crate::env::Env;
    #[cfg(unix)]
    use crate::fake_exec;
    use crate::git::RealGit;
    use crate::out::{Encoding, Out, Sink};
    use crate::tempdir::TempDir;
    use std::cell::Cell;

    fn with_ctx<T>(body: impl FnOnce(&Ctx, &Path) -> T) -> T {
        let d = TempDir::new();
        let root = crate::paths::resolve_lenient(d.path()).unwrap();
        let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = Vec::new();
        for name in ["PATH", "SYSTEMROOT", "SystemRoot", "PATHEXT"] {
            if let Some(value) = std::env::var_os(name) {
                pairs.push((name.into(), value));
            }
        }
        let env = Env::from_pairs(pairs);
        let git = RealGit::new(&env).unwrap();
        let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(), sink());
        let ctx = Ctx { home: crate::paths::home_at(&root, None, None).unwrap(), cwd: &root, env: &env, git: &git, out: &out, clock: &WallClock };
        body(&ctx, &root)
    }

    /// 관측한 출력은 티켓에 적힌다. 부른 세션의 번호와 창의 접속 열쇠를 명령에 주지 않는다.
    #[test]
    fn the_command_gets_no_session_variables() {
        with_ctx(|ctx, root| {
            let own = ["ANTIGRAVITY_CSRF_TOKEN", "ANTIGRAVITY_LS_ADDRESS", "ANTIGRAVITY_ROOT_CONVERSATION_ID", "CLAUDE_CODE_SESSION_ID", "PROVIDER_KEY"];
            let env = Env::from_pairs(ctx.env.iter().map(|(name, value)| (name.to_os_string(), value.to_os_string())).chain(own.map(|name| (name.into(), "v".into()))));
            let spawn = |spec: &SpawnSpec, _: &ExecSearch, _: Duration| finished(0, &spec.env.iter().map(|(name, _)| format!("{}\n", name.to_string_lossy())).collect::<String>());
            let ctx = Ctx { home: ctx.home.clone(), env: &env, ..*ctx };
            let run = run_confirmation_with(&ctx, &spawn, "t", root, "PROVIDER_KEY", Duration::from_secs(5)).unwrap();
            assert_eq!(run.status, "resolved", "{}", run.observed);
            assert!(!run.observed.contains("ANTIGRAVITY") && !run.observed.contains("SESSION_ID"), "{}", run.observed);
        });
    }

    fn finished(returncode: i32, stdout: &str) -> Result<Captured, CaptureError> {
        Ok(Captured { returncode, stdout: stdout.as_bytes().to_vec(), stderr: Vec::new() })
    }

    /// 금지 토큰이 든 명령은 띄우지 않고 거절한다(Python `test_confirmation_refuses_a_command_outside_the_safety_boundary`).
    #[test]
    fn refuses_forbidden_tokens_without_spawning() {
        with_ctx(|ctx, root| {
            let calls = Cell::new(0);
            let spawn = |_: &SpawnSpec, _: &ExecSearch, _: Duration| {
                calls.set(calls.get() + 1);
                finished(0, "")
            };
            for command in ["echo a && echo b", "echo a | cat", "echo $(id)", "  "] {
                let error = run_confirmation_with(ctx, &spawn, command, root, "a", Duration::from_secs(5)).unwrap_err();
                assert!(matches!(error, ConfirmationError::Refused(_)), "{command}");
            }
            assert_eq!(calls.get(), 0);
            let error = run_confirmation_with(ctx, &spawn, "echo 'open", root, "a", Duration::from_secs(5)).unwrap_err();
            assert!(matches!(error, ConfirmationError::Refused(ref text) if text == "No closing quotation"), "{error:?}");
        });
    }

    /// 개수 기대값은 0 인지 아닌지만 본다(R4-02 `expected_match`). rc 가 0 이 아니면 기대값이 맞아도 unresolved 다
    /// (Python `test_t1086_confirmation_command_judges_counts_by_zero_or_not`).
    #[test]
    fn judges_counts_by_zero_or_not_and_needs_rc_zero() {
        with_ctx(|ctx, root| {
            let spawn = |spec: &SpawnSpec, _: &ExecSearch, _: Duration| match spec.argv[1].as_str() {
                "many" => finished(0, "test result: ok. 13 passed; 0 failed\n"),
                "none" => finished(0, "test result: ok. 0 passed; 0 failed\n"),
                _ => finished(1, "test result: ok. 13 passed\n"),
            };
            let run = |word: &str| run_confirmation_with(ctx, &spawn, &format!("t {word}"), root, "test result: ok. 1 passed", Duration::from_secs(5)).unwrap();
            assert_eq!(run("many").status, "resolved");
            assert_eq!(run("none").status, "unresolved");
            let failed = run("red");
            assert_eq!(failed.status, "unresolved");
            assert!(failed.observed.starts_with("rc=1\n"), "{}", failed.observed);
        });
    }

    /// 실제 프로세스를 띄워 표준 출력 뒤 표준 오류를 관측한다. 없는 실행 파일은 unresolved 관측이다(Python
    /// `test_confirmation_command_runs_a_real_process`).
    #[cfg(unix)]
    #[test]
    fn runs_a_real_process_and_records_launch_failures() {
        with_ctx(|ctx, root| {
            let script = root.join("probe.sh");
            fake_exec::write_executable(&script, "#!/bin/sh\necho out-line\necho err-line >&2\nexit 0\n");
            let command = crate::paths::display(&script);
            let run = run_pm_review_confirmation_command(ctx, &command, root, "err-line", Duration::from_secs(30)).unwrap();
            assert_eq!(run.status, "resolved");
            assert!(run.observed.starts_with("rc=0\n"), "{}", run.observed);
            let missing = run_pm_review_confirmation_command(ctx, "no-such-command-r408", root, "x", Duration::from_secs(30)).unwrap();
            assert_eq!(missing.status, "unresolved");
            assert_eq!(missing.observed, "rc=실행 실패(OS 오류: no-such-command-r408 실행 파일을 찾지 못했다)");
        });
    }

    /// 시간 초과는 트리째 끊고(손자 포함) `rc=timeout(<초>s)` 관측이다(D9).
    #[cfg(unix)]
    #[test]
    fn timeout_ends_the_tree_and_is_unresolved() {
        with_ctx(|ctx, root| {
            let pid_file = root.join("grandchild.pid");
            let script = root.join("slow.sh");
            fake_exec::write_executable(&script, &format!("#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwait\n", crate::paths::display(&pid_file)));
            let run = run_pm_review_confirmation_command(ctx, &crate::paths::display(&script), root, "x", Duration::from_secs(1)).unwrap();
            assert_eq!(run, ConfirmationRun { status: "unresolved", observed: "rc=timeout(1s)".into() });
            let pid = std::fs::read_to_string(&pid_file).unwrap().trim().to_string();
            let started = std::time::Instant::now();
            loop {
                let stat = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid]).output().unwrap();
                let stat = String::from_utf8_lossy(&stat.stdout).trim().to_string();
                if stat.is_empty() || stat.starts_with('Z') {
                    break;
                }
                assert!(started.elapsed() < Duration::from_secs(10), "손자 {pid} 가 남았다");
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }

    fn verify_row(id: &str, command: &str, expected: &str) -> pm_core::review::VerifyRow {
        pm_core::review::VerifyRow {
            id: id.into(),
            machine_verifiable: true,
            command: command.into(),
            expected: expected.into(),
            before: "옛 값".into(),
            reason: String::new(),
        }
    }

    fn template(machine: Vec<(u64, pm_core::review::VerifyRow)>, pm_owned: Vec<(u64, pm_core::review::VerifyRow)>) -> VerifyTemplate {
        VerifyTemplate {
            machine_rows: machine,
            reviewer_required: Vec::new(),
            gap: Vec::new(),
            stale: Vec::new(),
            missing: Vec::new(),
            prefill_rows: Vec::new(),
            pm_owned_rows: pm_owned,
        }
    }

    /// `test_confirmation_runs_the_command_and_records_the_observed_value`·`test_confirmation_is_unresolved_when_expected_is_absent_or_rc_is_nonzero`
    /// — 기계 행마다 명령을 돌려 관측값을 적고, 기대값이 없거나 rc 가 0 이 아니면 unresolved. 같은 명령도 행마다 돈다.
    #[test]
    fn confirmations_run_each_machine_row() {
        with_ctx(|ctx, root| {
            let calls = Cell::new(0);
            let spawn = |spec: &SpawnSpec, _: &ExecSearch, _: Duration| {
                calls.set(calls.get() + 1);
                match spec.argv[1].as_str() {
                    "ok" => finished(0, "true\n"),
                    _ => finished(3, "true\n"),
                }
            };
            let rows = run_confirmations_with(
                ctx,
                &spawn,
                &template(vec![(2, verify_row("F-001", "t ok", "true")), (2, verify_row("F-002", "t ok", "false")), (2, verify_row("F-003", "t red", "true"))], vec![]),
                root,
            )
            .unwrap();
            assert_eq!(calls.get(), 3);
            let summary: Vec<(u64, &str, &str, &str)> = rows.iter().map(|(round, row)| (*round, row.id.as_str(), row.status.as_str(), row.observed.as_str())).collect();
            assert_eq!(summary, [(2, "F-001", "resolved", "rc=0\ntrue\n"), (2, "F-002", "unresolved", "rc=0\ntrue\n"), (2, "F-003", "unresolved", "rc=3\ntrue\n")]);
            assert!(rows.iter().all(|(round, row)| row.round == *round && row.command.starts_with("t ")));
        });
    }

    /// `test_pm_owned_terminal_confirmation_is_generated_without_running_a_command` — PM 소유 행은 실행 없이 resolved, round 오름차순.
    #[test]
    fn pm_owned_rows_are_resolved_without_running() {
        with_ctx(|ctx, root| {
            let calls = Cell::new(0);
            let spawn = |_: &SpawnSpec, _: &ExecSearch, _: Duration| {
                calls.set(calls.get() + 1);
                finished(0, "ok\n")
            };
            let rows = run_confirmations_with(ctx, &spawn, &template(vec![(4, verify_row("F-002", "t a", "ok"))], vec![(2, verify_row("F-001", "pm-owned", "PM 이 닫음"))]), root).unwrap();
            assert_eq!(calls.get(), 1);
            assert_eq!(rows[0], (2, MachineConfirmation { id: "F-001".into(), status: "resolved".into(), command: "pm-owned".into(), observed: "PM 이 닫음".into(), round: 2 }));
            assert_eq!(rows[1].0, 4);
            let refused = run_confirmations_with(ctx, &spawn, &template(vec![(1, verify_row("F-9", "a && b", "x"))], vec![]), root).unwrap_err();
            assert!(matches!(refused, ConfirmationsError::Review(ref error) if error.code == ReviewErrorCode::Malformed), "{refused:?}");
            let unsplit = run_confirmations_with(ctx, &spawn, &template(vec![(1, verify_row("F-9", "t 'open", "x"))], vec![]), root).unwrap_err();
            assert!(matches!(unsplit, ConfirmationsError::Refused(ref text) if text == "No closing quotation"), "{unsplit:?}");
            assert_eq!(calls.get(), 1);
        });
    }
}
