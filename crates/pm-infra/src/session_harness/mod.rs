//! 하네스가 달라지는 자리 하나 (ADR-0116).
//!
//! 명령과 지켜보는 프로세스는 `SessionHarness` 만 부르고 하네스 이름으로 갈라지지 않는다. 이름으로 고르는 자리는 `harness_for`
//! 하나다.

mod claude;

use crate::ctx::Ctx;
use crate::env::Env;
use crate::harness::delegate_env::child_env;
use crate::process::{child_path, run_captured, run_until_exit, CaptureError, Captured, ChildEnv, ExecSearch, InterruptGuard, ProcessTree, SpawnSpec, SystemClock, KILL_GRACE};
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::worktree_records::SessionRow;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// 세션에 되는 것.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HarnessCan {
    pub fork: bool,
    /// 도구 호출 사이에 새 글을 스스로 읽는다.
    pub reads_between_tools: bool,
    pub wake_from_outside: bool,
}

/// 새 세션을 띄울 때의 값. 그 대화가 끝날 때까지 바꾸지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// 하네스의 목록에 보이는 이름(`<task> <세션 이름>`).
    pub title: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub permission: Option<String>,
}

/// 하네스 목록에 보이는 세션 이름.
pub fn session_title(task: &str, name: &str) -> String {
    format!("{task} {name}")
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
    Unknown(String),
}

/// 하네스를 부르지 못한 까닭.
#[derive(Debug)]
pub enum SessionError {
    NotSupported(String),
    Launch(String),
    Failed { code: i32, text: String },
    Unreadable(String),
    /// 세션이 PM 홈이 아닌 폴더에서 돈다.
    OtherFolder(String),
    TimedOut(u64),
    Interrupted,
    Engine(EngineError),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::NotSupported(text) | SessionError::Launch(text) | SessionError::Unreadable(text) => f.write_str(text),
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
}

/// 하네스 이름으로 고르는 유일한 자리. 값 하나는 하네스에 목록을 한 번만 묻는다. 다시 보려면 새로 만든다.
pub fn harness_for<'a>(ctx: &'a Ctx<'a>, harness: &str) -> Result<Box<dyn SessionHarness + 'a>, SessionError> {
    match harness {
        claude::NAME => Ok(Box::new(claude::Claude::new(ctx)?)),
        other => Err(SessionError::NotSupported(format!("{other} 세션을 띄우거나 깨우는 방법이 아직 없다. `claude` 를 쓴다"))),
    }
}

/// 하네스와 떼어 낸 `pm` 프로세스가 받는 환경 — 허용 목록만 남긴다. 부모 세션의 번호가 섞이지 않는다.
pub fn session_env(harness: &str, source: &Env, cwd: &Path) -> Result<ChildEnv, SessionError> {
    child_env(Os::CURRENT, harness, source, cwd)?.map_err(|error| SessionError::Launch(error.message().to_string()))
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
        self.run(argv, timeout, false)
    }

    /// 뒤에서 도는 서비스를 남기는 명령 — 부모가 끝나면 돌아온다.
    fn until_exit(&self, argv: Vec<String>, timeout: Duration) -> Result<String, SessionError> {
        self.run(argv, timeout, true)
    }

    fn run(&self, argv: Vec<String>, timeout: Duration, leaves_service: bool) -> Result<String, SessionError> {
        let program = argv.first().cloned().unwrap_or_default();
        let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
        let pathext = self.ctx.env.get("PATHEXT")?;
        let search = ExecSearch { path: child_path(self.env), pathext, base: self.ctx.cwd };
        let spec = SpawnSpec { argv, cwd: Some(self.ctx.home.root.clone()), env: self.env.clone(), stdin: None, grace: KILL_GRACE };
        let clock = Arc::new(SystemClock);
        let ran = if leaves_service {
            run_until_exit(&spec, &search, timeout, clock, Some(&guard), DRAIN_AFTER_EXIT)
        } else {
            run_captured(&spec, &search, timeout, clock, Some(&guard))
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
        Ok(stdout)
    }
}
