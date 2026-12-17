//! 리뷰·시험 계약 확인 명령 실행 (Python `infra/review_command.py` 의 `run_pm_review_confirmation_command`·`_run_required_test`).
//!
//! 명령은 금지 토큰 거절 → POSIX `shlex.split` → 셸 없이 띄움(작업 폴더 = 저장소 뿌리, 환경은 부모 그대로)이다. 시간 초과는
//! 프로세스 트리째 끊는다(D9). 띄우기 실패와 시간 초과는 `unresolved` 관측으로 남긴다(통과로 접지 않는다).
//!
//! 한 번의 돌려받기 안에서 글자까지 같은 명령은 한 번만 실행하고 그 결과를 함께 쓴다(`ConfirmationRuns`, PM 판단 2026-12-11).
//! 기대값 확인은 행마다 따로 한다.

use crate::ctx::Ctx;
use crate::fs::os_error_text;
use crate::process::{run_captured, CaptureError, Captured, ExecSearch, InterruptGuard, LaunchError, SpawnSpec, SystemClock, INTERRUPTED_TYPE_NAME, KILL_GRACE};
use pm_core::exit::EngineError;
use pm_core::review::{
    assert_verify_command_shape, expected_match, MachineConfirmation, ReviewError, ReviewErrorCode, PM_REVIEW_CONFIRMATION_RESOLVED,
    PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND,
};
use pm_core::review_state::VerifyTemplate;
use pm_core::review_contract::pm_review_observed_excerpt;
use pm_core::shell_policy::shlex_split;
use pm_pycompat::pyfmt::py_repr_str;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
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

/// Python `subprocess.run` 이 내는 `OSError` 의 `<이름>: <글>`.
fn launch_failure_text(error: &LaunchError) -> Option<String> {
    match error {
        LaunchError::NotFound { name } => Some(format!("FileNotFoundError: [Errno 2] No such file or directory: {}", py_repr_str(name))),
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
    let spec = SpawnSpec { argv, cwd: Some(cwd.to_path_buf()), env: crate::process::child_env_of(ctx.env), stdin: None, grace: KILL_GRACE };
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
        Err(CaptureError::Io(message)) => return Err(EngineError::new("OSError", message).into()),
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

/// 한 번의 돌려받기 안의 확인 결과 — 같은 (명령, 작업 폴더) 는 한 번만 실행한다.
pub struct ConfirmationRuns<'a> {
    spawn: &'a Spawn<'a>,
    done: RefCell<Vec<((String, PathBuf), Result<Outcome, String>)>>,
}

impl Default for ConfirmationRuns<'static> {
    fn default() -> Self {
        ConfirmationRuns { spawn: &spawn_real, done: RefCell::new(Vec::new()) }
    }
}

impl<'a> ConfirmationRuns<'a> {
    #[cfg(test)]
    fn with_spawn(spawn: &'a Spawn<'a>) -> ConfirmationRuns<'a> {
        ConfirmationRuns { spawn, done: RefCell::new(Vec::new()) }
    }

    /// 확인 한 번(같은 명령이면 앞 결과를 쓴다). 모양 거절도 명령마다 한 번 정해진다.
    pub fn confirm(&self, ctx: &Ctx, command: &str, cwd: &Path, expected: &str) -> Result<ConfirmationRun, ConfirmationError> {
        let key = (command.to_string(), cwd.to_path_buf());
        let remembered = self.done.borrow().iter().find(|(seen, _)| *seen == key).map(|(_, outcome)| outcome.clone());
        let outcome = match remembered {
            Some(outcome) => outcome,
            None => {
                let outcome = match split_argv(command) {
                    Ok(argv) => match run_once(ctx, self.spawn, argv, cwd, PM_REVIEW_CONFIRMATION_COMMAND_TIMEOUT) {
                        Ok(outcome) => Ok(outcome),
                        Err(ConfirmationError::Refused(text)) => Err(text),
                        Err(error) => return Err(error),
                    },
                    Err(ConfirmationError::Refused(text)) => Err(text),
                    Err(error) => return Err(error),
                };
                self.done.borrow_mut().push((key, outcome.clone()));
                outcome
            }
        };
        outcome.map(|outcome| outcome.judged(expected)).map_err(ConfirmationError::Refused)
    }

    /// `_run_required_test(command, expected, cwd=)` — 필수 시험 한 건의 실패 사유(통과면 None).
    pub fn required_test_problem(&self, ctx: &Ctx, command: &str, expected: &str, cwd: &Path) -> Result<Option<String>, EngineError> {
        match self.confirm(ctx, command, cwd, expected) {
            Err(ConfirmationError::Refused(text)) => Ok(Some(format!("실행할 수 없습니다: {text}"))),
            Err(ConfirmationError::Engine(error)) => Err(error),
            Ok(run) if run.status == PM_REVIEW_CONFIRMATION_RESOLVED => Ok(None),
            Ok(run) => Ok(Some(format!("green이 아닙니다: `{command}` · expected={} · 관측: {}", py_repr_str(expected), run.observed))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock as WallClock;
    use crate::env::Env;
    use crate::git::RealGit;
    use crate::out::{Encoding, Out, Sink};
    use crate::tempdir::TempDir;
    use std::cell::Cell;

    /// 가짜 실행 파일 쓰기(`tests/support/fake_exec.rs` 와 같은 방식): 쓰기를 자식 `cat` 에 맡겨 다른 시험 스레드의 fork 가 쓰기
    /// 기술자를 물려받지 않게 한다(ETXTBSY).
    #[cfg(unix)]
    mod fake_exec {
        pub fn write_executable(path: &std::path::Path, contents: &str) {
            use std::io::Write;
            let mut child = std::process::Command::new("/bin/sh")
                .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
                .arg(path)
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(contents.as_bytes()).unwrap();
            assert!(child.wait().unwrap().success());
        }
    }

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
            assert_eq!(missing.observed, "rc=실행 실패(FileNotFoundError: [Errno 2] No such file or directory: 'no-such-command-r408')");
        });
    }

    /// 계약이 지목한 시험 파일을 지운 라운드는 계약 명령이 그 대상을 찾지 못해 초록이 아니다 — 지우기를 막는 것은 이 명령 실행이다
    /// (Python `test_deletion_is_shared_by_both_checks_and_the_architect_command_catches_it` 의 명령 몫. 변경 경로 몫은 diff 검사를
    /// PM 판단으로 옮기지 않아 없다).
    #[cfg(unix)]
    #[test]
    fn a_deleted_contract_target_is_not_green() {
        with_ctx(|ctx, root| {
            let script = root.join("contract.sh");
            fake_exec::write_executable(&script, "#!/bin/sh
if [ -f tests/test_target.py ]; then echo '1 passed'; exit 0; fi
echo 'no tests ran'; exit 4
");
            std::fs::create_dir_all(root.join("tests")).unwrap();
            std::fs::write(root.join("tests/test_target.py"), "def test_target():\n    assert True\n").unwrap();
            let command = crate::paths::display(&script);
            let runs = ConfirmationRuns::default();
            assert_eq!(runs.required_test_problem(ctx, &command, "1 passed", root).unwrap(), None);
            std::fs::remove_file(root.join("tests/test_target.py")).unwrap();
            let fresh = ConfirmationRuns::default();
            let problem = fresh.required_test_problem(ctx, &command, "1 passed", root).unwrap().unwrap();
            assert!(problem.contains("green이 아닙니다"), "{problem}");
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

    /// 한 번의 돌려받기 안에서 같은 명령은 한 번만 띄우고, 기대값은 행마다 따로 본다.
    #[test]
    fn same_command_runs_once_per_collect_and_each_expectation_is_judged() {
        with_ctx(|ctx, root| {
            let calls = Cell::new(0);
            let spawn = |_: &SpawnSpec, _: &ExecSearch, _: Duration| {
                calls.set(calls.get() + 1);
                finished(0, "alpha\n")
            };
            let runs = ConfirmationRuns::with_spawn(&spawn);
            assert_eq!(runs.required_test_problem(ctx, "t a", "alpha", root).unwrap(), None);
            let problem = runs.required_test_problem(ctx, "t a", "beta", root).unwrap().unwrap();
            assert!(problem.starts_with("green이 아닙니다: `t a` · expected='beta' · 관측: rc=0\n"), "{problem}");
            assert_eq!(calls.get(), 1);
            let refused = runs.required_test_problem(ctx, "t a && b", "x", root).unwrap().unwrap();
            assert!(refused.starts_with("실행할 수 없습니다: confirmation.command 는 "), "{refused}");
            runs.required_test_problem(ctx, "t b", "alpha", root).unwrap();
            assert_eq!(calls.get(), 2);
        });
    }
}
