//! 하네스가 달라지는 자리 하나 (ADR-0116).
//!
//! 명령과 지켜보는 프로세스는 `SessionHarness` 만 부르고 하네스 이름으로 갈라지지 않는다. 이름으로 고르는 자리는 `harness_for`
//! 하나다.

mod agy;
mod claude;
mod codex;
mod opencode;

use crate::ctx::Ctx;
use crate::env::Env;
use crate::fs::{lock_is_held, read_text, write_atomic_shared, FsError};
use crate::harness::child_env::child_env;
use crate::paths::{display, resolve_lenient, session_file};
use crate::process::{child_path, resolve_executable, run_captured, run_until_exit, CaptureError, Captured, ChildEnv, ExecSearch, InterruptGuard, ProcessTree, SpawnSpec, SystemClock, KILL_GRACE};
use crate::session_store::{is_tool_env, SessionClaim};
use pm_core::conf_schema::HARNESS_CHOICES;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::session_rules::row_task;
use pm_core::worktree_records::{OpenedBy, SessionRow};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 깨우는 줄을 넣는 때.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// 쉴 때만 넣는다. 일하는 중에는 훅의 알림 줄이나 턴 끝의 훅이 읽게 한다.
    WhenIdle,
    /// 언제든 넣는다. 하네스가 도구 사이나 턴이 끝난 뒤에 읽는다.
    AnyTime,
    /// 명령이 넣지 않는다. 지켜보는 프로세스가 턴으로 돌린다.
    ByWatcher,
    /// 명령이 넣지 않는다. 그 창 안에서 뜬 배달 프로세스가 넣는다.
    FromInside,
}

/// 세션에 되는 것.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HarnessCan {
    pub fork: bool,
    pub delivery: Delivery,
    /// 하네스가 도구 출력의 가운데를 자르지 않는 바이트 수. 자르지 않으면 None 이다.
    pub output_bytes: Option<usize>,
}

/// 새 세션을 띄울 때의 값. 그 대화가 끝날 때까지 바꾸지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// 하네스의 목록에 보이는 이름.
    pub title: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub permission: Option<String>,
}

/// 하네스 목록에 보이는 세션 이름(`<task> <이름>`). 프로젝트의 세션이면 이름만이다.
pub fn session_title(task: &str, name: &str) -> String {
    format!("{} {name}", row_task(name, task)).trim_start().to_string()
}

/// 턴이 도는 꼴.
pub enum Turn {
    /// 하네스의 서비스가 턴을 돌린다.
    ByHarness,
    /// `pm` 이 띄운 프로세스가 턴 하나를 돌리고 끝난다.
    ByProcess(ProcessTree),
}

/// 세션의 지금 상태. 하네스의 모르는 답은 쉼이나 닫힘이 아니라 까닭이 있는 모름이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    Working,
    Idle,
    /// 사용자의 허용을 기다린다. 하네스가 알려 준 까닭이다.
    WaitingForUser(String),
    Closed,
    /// 턴이 오류로 끝났다. 쉼과 같이 다시 깨울 수 있다.
    Failed(String),
    Unknown(String),
}

/// 하네스를 부르지 못한 까닭.
#[derive(Debug)]
pub enum SessionError {
    Launch(String),
    Failed { code: i32, text: String },
    Unreadable(String),
    /// 세션이 PM 홈이 아닌 폴더에서 돈다.
    OtherFolder(String),
    /// 그 세션이 없거나 닿을 창이 없다.
    Closed(String),
    /// 줄은 하네스에 남겼으나 지금 읽을 창이 있는지 모른다. 창을 다시 열면 읽는다.
    Queued(String),
    TimedOut(u64),
    Interrupted,
    Engine(EngineError),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Launch(text)
            | SessionError::Unreadable(text)
            | SessionError::Closed(text)
            | SessionError::Queued(text) => f.write_str(text),
            SessionError::Failed { code, text } => write!(f, "하네스 명령이 종료 {code} 로 끝났다: {text}"),
            SessionError::OtherFolder(folder) => write!(f, "세션이 PM 홈이 아닌 {folder} 에서 돈다"),
            SessionError::TimedOut(seconds) => write!(f, "하네스가 {seconds}초 안에 답하지 않았다"),
            SessionError::Interrupted => f.write_str("Ctrl+C 로 멈췄다"),
            SessionError::Engine(error) => f.write_str(&error.detail),
        }
    }
}

impl From<EngineError> for SessionError {
    fn from(error: EngineError) -> Self {
        SessionError::Engine(error)
    }
}

/// 하네스 하나의 방법.
pub trait SessionHarness {
    /// 이 세션에 되는 것. 띄운 쪽에 따라 달라진다.
    fn can(&self, row: &SessionRow) -> HarnessCan;
    /// 새 대화로 첫 턴을 시작한다. `from` 이 있으면 그 대화를 나눠 시작한다.
    fn start(&self, launch: &Launch, from: Option<&SessionRow>, line: &str) -> Result<Turn, SessionError>;
    /// 쉬거나 멈춘 대화에 한 줄을 넣는다. 하네스가 새 세션 번호를 주면 그 행의 `session` 을 새 번호로 바꾼다.
    fn wake(&self, row: &SessionRow, line: &str) -> Result<Turn, SessionError>;
    fn state(&self, row: &SessionRow) -> Result<SessionState, SessionError>;
    fn stop(&self, row: &SessionRow) -> Result<(), SessionError>;
    /// 사용자가 터미널에서 이 세션을 여는 명령.
    fn open_command(&self, row: &SessionRow) -> Option<String>;
    /// 새 세션의 권한 방식. `of_pm` 은 같은 하네스에 있는 PM 의 지금 방식이다. 권한 방식을 받지 않는 하네스는 None 이다.
    fn permission(&self, _of_pm: Option<&str>) -> Option<String> {
        None
    }
    /// 이 하네스가 받지 못하는 모델 이름이나 추론 값이면 까닭. `settings` 는 값을 읽은 설정 묶음(`delegate.developer.hard`)이다.
    fn values_problem(&self, _settings: &str, _model: &str, _reasoning: Option<&str>) -> Option<String> {
        None
    }
    /// 도구 명령에서 부른, `opened_by` 가 연 세션 `session` 에 메시지를 넣을 수 없으면 그 까닭.
    fn unreachable_reason(&self, _session: &str, _opened_by: OpenedBy) -> Result<Option<String>, SessionError> {
        Ok(None)
    }
    /// 이 프로세스가 사용자가 연 `row` 의 창 안에 있고 그 창에 글을 넣을 수 있으면, 배달 프로세스에 줄 환경.
    fn inside_env(&self, _row: &SessionRow) -> Result<Option<ChildEnv>, SessionError> {
        Ok(None)
    }
    /// 종료 코드와 출력으로 안 턴의 실패. None 이면 성공이다.
    fn turn_error(&self, code: i32, _stdout: &str, stderr: &str) -> Option<String> {
        failed_turn(code, last_text_line(stderr))
    }
    /// 도는 턴이나 끝난 턴의 표준 출력으로 안 대화 `session` 의 찬 정도(%). 하네스가 훅이나 상태줄로 알려 주면 None 이다.
    fn used_pct(&self, _session: &str, _stdout: &str) -> Option<i64> {
        None
    }
    /// 사용자가 연 창이 그 대화를 쥐고 있어 턴이 돌지 못했으면 그 창에 `line` 을 보낸 결과. `error` 는 `turn_error` 의 글이다. 다른 실패면
    /// None 이다.
    fn hand_to_window(&self, _row: &SessionRow, _error: &str, _line: &str) -> Option<Result<(), SessionError>> {
        None
    }
}

/// 등록하려는 세션에 보낸 메시지가 닿지 않을 까닭. PM 과 역할의 등록이 함께 쓴다.
pub fn unreachable_problem(ctx: &Ctx, claim: &SessionClaim, opened_by: OpenedBy) -> Result<Option<String>, EngineError> {
    match harness_for(ctx, &claim.harness).and_then(|harness| harness.unreachable_reason(&claim.session, opened_by)) {
        Ok(reason) => Ok(reason),
        Err(SessionError::Engine(error)) => Err(error),
        Err(error) => Ok(Some(format!("이 세션에 메시지를 넣을 수 있는지 확인하지 못했다. {error}"))),
    }
}

/// 하네스 이름으로 고르는 유일한 자리. 값 하나는 하네스에 목록을 한 번만 묻는다. 다시 보려면 새로 만든다.
pub fn harness_for<'a>(ctx: &'a Ctx<'a>, harness: &str) -> Result<Box<dyn SessionHarness + 'a>, SessionError> {
    match harness {
        claude::NAME => Ok(Box::new(claude::Claude::new(ctx)?)),
        codex::NAME => Ok(Box::new(codex::Codex::new(ctx)?)),
        opencode::NAME => Ok(Box::new(opencode::Opencode::new(ctx)?)),
        agy::NAME => Ok(Box::new(agy::Agy::new(ctx)?)),
        other => Err(SessionError::Launch(format!("{other} 세션을 띄우거나 깨우는 방법이 없다. `{}` 가운데 하나를 쓴다", HARNESS_CHOICES.join("`, `")))),
    }
}

fn by_pm(row: &SessionRow) -> bool {
    row.opened_by == OpenedBy::Pm
}

/// 하네스와 떼어 낸 `pm` 프로세스가 받는 환경 — 허용 목록만 남긴다. 부모 세션의 번호가 섞이지 않는다.
pub fn session_env(harness: &str, source: &Env, cwd: &Path) -> Result<ChildEnv, SessionError> {
    child_env(Os::CURRENT, harness, source, cwd)?.map_err(|error| SessionError::Launch(error.message().to_string()))
}

/// 지켜보는 프로세스와 관리자 앱이 부르는 `pm` 의 환경: 부른 쪽의 환경에서 하네스가 도구 명령에만 주는 변수(세션 번호, agy 창의 접속 열쇠)를 뺀 것이다. 다른 하네스의 PM 도 깨우고, 꺼진 OpenCode 서비스를
/// 띄울 수도 있어 하네스 하나의 허용 목록으로 줄이지 않는다. 하네스를 부를 때는 `session_env` 가 다시 줄인다. 앱의 명령은
/// 어디에서 띄웠든 사용자가 부른 것이라 그 세션의 task 로 좁히지 않는다.
pub fn watch_env(source: &Env) -> ChildEnv {
    // Windows 는 드라이브마다의 폴더를 `=C:` 같은 이름으로 함께 준다. 넘길 수 있는 변수가 아니다.
    let passes = |name: &std::ffi::OsStr| !name.as_encoded_bytes().contains(&b'=') && !is_tool_env(name);
    source.iter().filter(|(name, _)| passes(name)).map(|(name, value)| (name.to_os_string(), value.to_os_string())).collect()
}

/// 하네스 실행 파일이 PATH 에 없으면 까닭. 첫 쓰기 전에 본다.
pub fn program_problem(ctx: &Ctx, harness: &str) -> Result<Option<String>, SessionError> {
    let env = session_env(harness, ctx.env, ctx.cwd)?;
    let search = ExecSearch { path: child_path(&env), pathext: ctx.env.get("PATHEXT")?, base: ctx.cwd };
    Ok(resolve_executable(harness, &search).err().map(|error| format!("`{harness}` 를 띄울 수 없다: {error}. 설치하거나 다른 하네스를 `--harness`, `--model` 로 준다")))
}

// ── 프로세스로 도는 턴 ────────────────────────────────────────────────────

pub(crate) const TURN_LOCK: &str = "turn.lock";
pub const TURN_FILE: &str = "turn";
pub const STOP_FILE: &str = "stop";
/// 도는 턴을 끊고 끝나기를 기다리는 시간.
const STOP_WAIT: Duration = Duration::from_secs(30);
const STOP_POLL: Duration = Duration::from_millis(100);
const ERROR_TEXT_CHARS: usize = 200;

/// 마지막 비지 않은 줄(200자까지).
fn last_text_line(text: &str) -> String {
    text.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default().chars().take(ERROR_TEXT_CHARS).collect()
}

fn failed_turn(code: i32, reason: String) -> Option<String> {
    match (code, reason.is_empty()) {
        (0, _) => None,
        (_, true) => Some(format!("종료 {code}")),
        _ => Some(format!("종료 {code}. {reason}")),
    }
}

/// 턴의 기록 `.turn` 을 쓴다.
pub(crate) fn write_turn(home: &Home, id: u64, running: bool, error: Option<&str>) -> Result<(), EngineError> {
    let row = JValue::Obj(vec![("running".into(), JValue::Bool(running)), ("error".into(), error.map_or(JValue::Null, |error| JValue::Str(error.into())))]);
    Ok(write_atomic_shared(&session_file(home, id, TURN_FILE), dumps(&row, JsonLayout::OneLine).as_bytes())?)
}

/// `.turn` 의 (도는 중, 까닭). 턴을 돌린 적이 없으면 None 이다.
pub(crate) fn read_turn(home: &Home, id: u64) -> Result<Option<(bool, Option<String>)>, EngineError> {
    let path = session_file(home, id, TURN_FILE);
    let text = match read_text(&path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if crate::fs::is_absent(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let bad = || EngineError::new("형식 오류", format!("{} 를 읽을 수 없다", display(&path)));
    let row = loads(&text).map_err(|_| bad())?;
    let Some(JValue::Bool(running)) = row.get("running") else { return Err(bad()) };
    Ok(Some((*running, row.get("error").and_then(JValue::as_str).map(str::to_string))))
}

/// `.turn.lock` 이 쥐여 있으면 일하는 중, 아니면 `.turn` 의 까닭으로 실패, 그 밖은 쉼이다. 쥔 쪽이 없는데 도는 중이라고 적혀 있으면 지켜보는
/// 프로세스가 사라진 것이다.
pub(crate) fn turn_state(home: &Home, id: u64) -> Result<SessionState, EngineError> {
    if lock_is_held(&session_file(home, id, TURN_LOCK))? {
        return Ok(SessionState::Working);
    }
    Ok(match read_turn(home, id)? {
        Some((true, _)) => SessionState::Failed("턴이 끝나기 전에 지켜보는 프로세스가 사라졌다".into()),
        Some((false, Some(error))) => SessionState::Failed(error),
        _ => SessionState::Idle,
    })
}

/// 도는 턴을 끊는다. 없으면 바로 끝난다. 끊는 것은 턴을 쥔 프로세스다. 30초가 지나도 끝나지 않으면 `TimedOut` 이다.
pub(crate) fn stop_turn(home: &Home, id: u64) -> Result<(), SessionError> {
    let lock = session_file(home, id, TURN_LOCK);
    if !lock_is_held(&lock).map_err(EngineError::from)? {
        return Ok(());
    }
    write_atomic_shared(&session_file(home, id, STOP_FILE), b"").map_err(EngineError::from)?;
    let started = Instant::now();
    while lock_is_held(&lock).map_err(EngineError::from)? {
        if started.elapsed() >= STOP_WAIT {
            return Err(SessionError::TimedOut(STOP_WAIT.as_secs()));
        }
        std::thread::sleep(STOP_POLL);
    }
    Ok(())
}

/// 하네스가 알려 준 폴더가 이 PM 홈인가(링크와 Windows 의 대소문자를 풀어 견준다).
fn is_home(ctx: &Ctx, folder: &str) -> Result<bool, SessionError> {
    let folder = Path::new(folder);
    Ok(folder.is_absolute() && resolve_lenient(folder)? == resolve_lenient(&ctx.home.root)?)
}

/// 하네스 명령 하나의 부르기.
struct Call<'c> {
    ctx: &'c Ctx<'c>,
    env: &'c ChildEnv,
}

/// 부모가 끝난 뒤 출력을 더 받는 시간. 하네스의 서비스가 파이프를 물려받아 쥐고 있어도 여기서 돌아온다.
const DRAIN_AFTER_EXIT: Duration = Duration::from_millis(500);

impl Call<'_> {
    /// 끝까지 기다려 받는다. 종료 코드가 0 이 아니면 `Failed` 다.
    fn finished(&self, argv: Vec<String>, timeout: Duration) -> Result<String, SessionError> {
        self.outputs(argv, timeout, false).map(|(stdout, _)| stdout)
    }

    /// 뒤에서 도는 서비스를 남기는 명령 — 부모가 끝나면 돌아온다.
    fn until_exit(&self, argv: Vec<String>, timeout: Duration) -> Result<String, SessionError> {
        self.outputs(argv, timeout, true).map(|(stdout, _)| stdout)
    }

    /// 표준 입력에 `line` 을 주고 띄우기만 한다.
    fn begin(&self, argv: Vec<String>, line: &str) -> Result<ProcessTree, SessionError> {
        let program = argv.first().cloned().unwrap_or_default();
        let spec = SpawnSpec { argv, cwd: Some(self.ctx.home.root.clone()), env: self.env.clone(), stdin: Some(line.to_string()), grace: KILL_GRACE };
        // 이 프로세스가 죽은 뒤 턴만 남아 같은 대화를 둘이 이어 가지 않게 묶는다.
        ProcessTree::spawn_bound(&spec, &self.search()?, Arc::new(SystemClock)).map_err(|error| SessionError::Launch(format!("`{program}` 를 띄우지 못했다: {error}")))
    }

    fn search(&self) -> Result<ExecSearch<'_>, SessionError> {
        Ok(ExecSearch { path: child_path(self.env), pathext: self.ctx.env.get("PATHEXT")?, base: self.ctx.cwd })
    }

    /// Ctrl+C 로 끊긴 뒤에도 끝까지 돌리는 정리.
    fn cleanup(&self, argv: Vec<String>, timeout: Duration) -> Result<(), SessionError> {
        self.ran(argv, timeout, false, None).map(drop)
    }

    /// 두 출력을 받는다.
    fn outputs(&self, argv: Vec<String>, timeout: Duration, leaves_service: bool) -> Result<(String, String), SessionError> {
        let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
        self.ran(argv, timeout, leaves_service, Some(&guard))
    }

    fn ran(&self, argv: Vec<String>, timeout: Duration, leaves_service: bool, guard: Option<&InterruptGuard>) -> Result<(String, String), SessionError> {
        let program = argv.first().cloned().unwrap_or_default();
        let search = self.search()?;
        let spec = SpawnSpec { argv, cwd: Some(self.ctx.home.root.clone()), env: self.env.clone(), stdin: None, grace: KILL_GRACE };
        let clock = Arc::new(SystemClock);
        let ran = if leaves_service {
            run_until_exit(&spec, &search, timeout, clock, guard, DRAIN_AFTER_EXIT)
        } else {
            run_captured(&spec, &search, timeout, clock, guard)
        };
        let Captured { returncode, stdout, stderr } = ran.map_err(|error| match error {
            CaptureError::Launch(error) => SessionError::Launch(format!("`{program}` 를 띄우지 못했다: {error}")),
            CaptureError::TimedOut => SessionError::TimedOut(timeout.as_secs()),
            CaptureError::Interrupted => SessionError::Interrupted,
            CaptureError::Cleanup(text) | CaptureError::Io(text) => EngineError::new("실행 오류", text).into(),
        })?;
        let (stdout, stderr) = (String::from_utf8_lossy(&stdout).into_owned(), String::from_utf8_lossy(&stderr).into_owned());
        if returncode != 0 {
            return Err(SessionError::Failed { code: returncode, text: format!("{stderr}{stdout}").trim().to_string() });
        }
        Ok((stdout, stderr))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;

    /// 지켜보는 프로세스의 환경에는 세 하네스의 변수가 있고 세션 번호와 agy 창의 접속 열쇠는 없다. 하네스마다의 환경에는 자기 것만 있다.
    #[test]
    fn environments_carry_no_session_number() {
        let pairs = ["PATH", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "OPENCODE_CONFIG", "PROVIDER_KEY", "CODEX_THREAD_ID", "CLAUDE_CODE_SESSION_ID", "OPENCODE_SESSION_ID", "ANTIGRAVITY_ROOT_CONVERSATION_ID", "ANTIGRAVITY_LS_ADDRESS", "ANTIGRAVITY_CSRF_TOKEN", "Antigravity_Other", "SystemRoot", "ComSpec", "TEMP"];
        let source = Env::from_pairs(pairs.map(|name| (std::ffi::OsString::from(name), std::ffi::OsString::from("x"))));
        let names = |env: ChildEnv| env.into_iter().map(|(name, _)| name.into_string().unwrap()).collect::<Vec<_>>();
        assert_eq!(names(watch_env(&source)), ["PATH", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "OPENCODE_CONFIG", "PROVIDER_KEY", "SystemRoot", "ComSpec", "TEMP"]);
        assert_eq!(HARNESS_CHOICES, [claude::NAME, codex::NAME, opencode::NAME, agy::NAME]);
        for (harness, own) in [(claude::NAME, "CLAUDE_CONFIG_DIR"), (codex::NAME, "CODEX_HOME"), (opencode::NAME, "OPENCODE_CONFIG")] {
            let names = names(session_env(harness, &source, Path::new("/")).unwrap());
            assert!(names.iter().any(|name| name == own), "{names:?}");
            assert!(!names.iter().any(|name| name.contains("SESSION") || name.contains("THREAD") || name == "PROVIDER_KEY"), "{names:?}");
        }
    }

    /// 턴의 기록과 잠금으로 안 상태.
    #[test]
    fn turn_records_become_states() {
        let folder = TempDir::new();
        let home = home_at(folder.path(), None, None).unwrap();
        assert_eq!(turn_state(&home, 3).unwrap(), SessionState::Idle);
        write_turn(&home, 3, true, None).unwrap();
        assert!(matches!(turn_state(&home, 3).unwrap(), SessionState::Failed(text) if text.contains("사라졌다")));
        let held = crate::fs::try_hold(&session_file(&home, 3, TURN_LOCK)).unwrap().unwrap();
        assert_eq!(turn_state(&home, 3).unwrap(), SessionState::Working);
        drop(held);
        // 같은 프로세스의 다른 시험이 자식을 띄우는 짧은 동안에는 그 자식도 잠금을 쥐고 있다.
        let released = Instant::now();
        while lock_is_held(&session_file(&home, 3, TURN_LOCK)).unwrap() {
            assert!(released.elapsed() < Duration::from_secs(60), "잠금이 풀리지 않는다");
            std::thread::sleep(Duration::from_millis(2));
        }
        write_turn(&home, 3, false, Some("종료 1")).unwrap();
        assert_eq!(turn_state(&home, 3).unwrap(), SessionState::Failed("종료 1".into()));
        write_turn(&home, 3, false, None).unwrap();
        assert_eq!(turn_state(&home, 3).unwrap(), SessionState::Idle);
        std::fs::write(session_file(&home, 3, TURN_FILE), "{").unwrap();
        assert!(turn_state(&home, 3).is_err());
        // 도는 턴이 없으면 끊기는 아무것도 남기지 않는다.
        stop_turn(&home, 4).unwrap();
        assert!(!session_file(&home, 4, STOP_FILE).exists());
    }

    #[test]
    fn failed_turns_have_a_reason() {
        assert_eq!(failed_turn(0, "글".into()), None);
        assert_eq!(failed_turn(3, String::new()).as_deref(), Some("종료 3"));
        assert_eq!(failed_turn(1, last_text_line("앞\n 까닭 \n\n")).as_deref(), Some("종료 1. 까닭"));
        assert_eq!(last_text_line(&"가".repeat(500)).chars().count(), 200);
    }
}
