//! Claude Code 의 세션 방법 (실제 `claude` 2.1.357 로 확인한 동작에 맞춤).
//!
//! - 상태는 `claude agents --json --all` 의 `status` 만 본다. 기다리는 훅이 도는 동안 `state` 는 쉬어도 `working` 이다. 멈춘 세션은
//!   목록에 `status` 없이 남으므로 `status` 가 없으면 닫힘이다.
//! - 이어 하기는 옵션을 하나도 주지 않고, 멈춘 뒤 1초가 넘어야 같은 번호로 이어진다. 옵션을 주면 같은 값이어도 새 번호의 복사본이 된다.
//!   앞 대화를 사용자의 창이 아직 쥐고 있으면 일부러 복사본(`--fork-session`)으로 이어, 창은 그대로 둔다. 새 번호가 나오면(앞 대화는
//!   그대로 들어 있다) 행의 번호를 새 번호로 바꾼다.

use super::{is_home, session_env, Call, Delivery, HarnessCan, Launch, SessionError, SessionHarness, SessionState, Turn};
use crate::ctx::Ctx;
use crate::harness::contract::fixed_reasoning_problem;
use crate::paths::display;
use crate::pool_store::edit_records;
use crate::process::ChildEnv;
use pm_core::exit::PmError;
use pm_core::worktree_records::SessionRow;
use pm_pycompat::pyjson::{loads, JValue};
use regex::Regex;
use std::cell::OnceCell;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

pub(super) const NAME: &str = "claude";
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(60);
/// 멈춘 뒤 이어 하기까지. 1초보다 이르면 새 번호의 복사본이 된다.
const AFTER_STOP: Duration = Duration::from_millis(1_500);
/// 조회가 바깥과 통신하지 않게 한다.
const QUIET_ENV: (&str, &str) = ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
const DEFAULT_PERMISSION: &str = "acceptEdits";
/// 계획만 세우는 방식. 물려주면 일을 할 수 없다.
const PLAN_PERMISSION: &str = "plan";
/// 창 없이 뒤에서 도는 세션의 `kind`.
const BACKGROUND: &str = "background";
const SHORT_ID_CHARS: usize = 8;

static BACKGROUNDED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"backgrounded\s+\S\s+([0-9a-fA-F]{8})").expect("상수 정규식"));

fn short(session: &str) -> String {
    session.chars().take(SHORT_ID_CHARS).collect()
}

/// 목록의 항목 하나.
#[derive(Clone, Debug)]
struct Agent {
    session: String,
    name: Option<String>,
    status: Option<String>,
    waiting_for: Option<String>,
    cwd: Option<String>,
    /// 사용자가 터미널에서 연 창이다.
    window: bool,
}

/// 목록 출력을 읽는다 — 배열이거나 `agents` 칸에 배열을 가진 객체다.
fn read_agents(text: &str) -> Result<Vec<Agent>, SessionError> {
    let unreadable = |reason: &str| SessionError::Unreadable(format!("`claude agents` 의 출력을 읽을 수 없다. {reason}: {}", text.trim()));
    let value = loads(text).map_err(|error| unreadable(&error.message))?;
    let rows = match &value {
        JValue::Arr(rows) => rows,
        other => match other.get("agents") {
            Some(JValue::Arr(rows)) => rows,
            _ => return Err(unreadable("배열이 아니다")),
        },
    };
    rows.iter()
        .map(|row| {
            let field = |key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string);
            Ok(Agent {
                session: field("sessionId").ok_or_else(|| unreadable("sessionId 가 없는 항목이 있다"))?,
                name: field("name"),
                status: field("status"),
                waiting_for: field("waitingFor"),
                cwd: field("cwd"),
                window: field("kind").is_some_and(|kind| kind != BACKGROUND),
            })
        })
        .collect()
}

pub(super) struct Claude<'a> {
    ctx: &'a Ctx<'a>,
    env: ChildEnv,
    agents: OnceCell<Vec<Agent>>,
}

impl<'a> Claude<'a> {
    pub(super) fn new(ctx: &'a Ctx<'a>) -> Result<Claude<'a>, SessionError> {
        Ok(Claude { ctx, env: session_env(NAME, ctx.env, ctx.cwd)?, agents: OnceCell::new() })
    }

    fn call(&self) -> Call<'_> {
        Call { ctx: self.ctx, env: &self.env }
    }

    /// 지금 목록을 묻는다.
    fn ask_agents(&self) -> Result<Vec<Agent>, SessionError> {
        let mut env = self.env.clone();
        env.push((QUIET_ENV.0.into(), QUIET_ENV.1.into()));
        let call = Call { ctx: self.ctx, env: &env };
        read_agents(&call.finished([NAME, "agents", "--json", "--all"].map(str::to_string).to_vec(), QUERY_TIMEOUT)?)
    }

    /// 한 번 묻고 기억하는 목록.
    fn agents(&self) -> Result<&[Agent], SessionError> {
        if self.agents.get().is_none() {
            // 방금 비어 있음을 보았으므로 넣기는 실패하지 않는다.
            let _ = self.agents.set(self.ask_agents()?);
        }
        Ok(self.agents.get().expect("방금 채운 목록"))
    }

    /// 이 행의 목록 항목. 등록 전이라 번호가 없으면 띄울 때 준 이름으로 도는 것을 찾는다. 앞 대화를 쥔 창은 `pm` 이 이어 연 것이 아니라 보지 않는다.
    fn agent(&self, row: &SessionRow) -> Result<Option<&Agent>, SessionError> {
        let agents = self.agents()?;
        if !row.session.is_empty() {
            return Ok(agents.iter().find(|agent| agent.session == row.session && !(agent.window && row.is_previous())));
        }
        // 이름은 task 와 역할뿐이라 다른 PM 홈의 세션과 겹친다. 이 홈에서 도는 것만 본다.
        let Some(title) = row.title() else { return Ok(None) };
        for agent in agents.iter().filter(|agent| agent.status.is_some() && agent.name.as_deref() == Some(title)) {
            if agent.cwd.as_deref().map_or(Ok(false), |cwd| is_home(self.ctx, cwd))? {
                return Ok(Some(agent));
            }
        }
        Ok(None)
    }

    /// 띄우거나 이어 연 명령이 알려 준 세션 번호의 앞 8자. 읽지 못하면 실패이고 출력을 그대로 보인다.
    fn backgrounded(&self, output: &str) -> Result<String, SessionError> {
        let found = BACKGROUNDED.captures(output).and_then(|captures| captures.get(1)).map(|id| id.as_str().to_string());
        found.ok_or_else(|| SessionError::Unreadable(format!("`claude --bg` 의 출력에서 세션 번호를 읽지 못했다: {}", output.trim())))
    }

    /// 이어 열며 바뀐 번호(앞 8자가 `id`)를 그 행에 적는다.
    fn renew(&self, row: &SessionRow, id: &str) -> Result<(), SessionError> {
        let renewed = self.ask_agents()?.into_iter().map(|agent| agent.session).find(|session| session.starts_with(id));
        let renewed = renewed.ok_or_else(|| SessionError::Unreadable(format!("이어 연 세션 {id} 를 `claude agents` 목록에서 찾지 못했다")))?;
        edit_records(&self.ctx.home, |records| {
            if records.by_id(row.id).is_none() {
                return Err(PmError::Reject(format!("이어 여는 사이에 {} 의 등록이 지워졌다", row.name)));
            }
            records.renew_session(row.id, &renewed);
            Ok(())
        })
        .map_err(|error| match error {
            PmError::Engine(error) => SessionError::Engine(error),
            PmError::Reject(text) => SessionError::Launch(text),
        })
    }

    /// 번호를 적지 못한 세션을 끈다. 두면 아무 행도 가리키지 않는 대화가 켜진 채 남는다. 돌려주는 것은 처음 오류이고, 끄지 못했으면 그 번호를 덧붙인다.
    fn stop_unrecorded(&self, id: &str, error: SessionError) -> SessionError {
        match self.call().cleanup([NAME, "stop", id].map(str::to_string).to_vec(), QUERY_TIMEOUT) {
            Ok(()) => error,
            Err(left) => SessionError::Launch(format!("{error}. 이어 연 세션 {id} 를 끄지도 못했다({left}). 끈다: `{NAME} stop {id}`")),
        }
    }
}

impl SessionHarness for Claude<'_> {
    fn can(&self, _row: &SessionRow) -> HarnessCan {
        HarnessCan { fork: true, delivery: Delivery::WhenIdle, output_bytes: None }
    }

    fn values_problem(&self, settings: &str, _model: &str, reasoning: Option<&str>) -> Option<String> {
        fixed_reasoning_problem(NAME, settings, reasoning)
    }

    fn start(&self, launch: &Launch, from: Option<&SessionRow>, line: &str) -> Result<Turn, SessionError> {
        let mut argv = vec![NAME.to_string()];
        if let Some(from) = from {
            argv.extend(["--resume".into(), from.session.clone(), "--fork-session".into()]);
        }
        argv.extend(["--bg".into(), "--name".into(), launch.title.clone()]);
        for (option, value) in [("--model", &launch.model), ("--effort", &launch.reasoning), ("--permission-mode", &launch.permission)] {
            if let Some(value) = value {
                argv.extend([option.to_string(), value.clone()]);
            }
        }
        argv.push(line.to_string());
        let id = self.backgrounded(&self.call().until_exit(argv, LAUNCH_TIMEOUT)?)?;
        match from {
            Some(from) if from.session.starts_with(&id) => Err(SessionError::Launch(format!("대화가 나뉘지 않고 원래 세션 {id} 가 이어졌다"))),
            _ => Ok(Turn::ByHarness),
        }
    }

    fn wake(&self, row: &SessionRow, line: &str) -> Result<Turn, SessionError> {
        if self.agent(row)?.is_some_and(|agent| agent.status.is_some()) {
            self.stop(row)?;
            std::thread::sleep(AFTER_STOP);
        }
        let held = row.is_previous() && self.agents()?.iter().any(|agent| agent.window && agent.status.is_some() && agent.session == row.session);
        let fork = held.then_some("--fork-session");
        let argv = [NAME, "--resume", &row.session].into_iter().chain(fork).chain(["--bg", line]).map(str::to_string).collect();
        let id = self.backgrounded(&self.call().until_exit(argv, LAUNCH_TIMEOUT)?)?;
        if !row.session.starts_with(&id) {
            self.renew(row, &id).map_err(|error| self.stop_unrecorded(&id, error))?;
        }
        Ok(Turn::ByHarness)
    }

    fn state(&self, row: &SessionRow) -> Result<SessionState, SessionError> {
        let Some(agent) = self.agent(row)? else { return Ok(SessionState::Closed) };
        if let Some(cwd) = agent.cwd.as_ref().filter(|_| agent.status.is_some()) {
            if !is_home(self.ctx, cwd)? {
                return Err(SessionError::OtherFolder(display(Path::new(cwd))));
            }
        }
        Ok(match agent.status.as_deref() {
            None => SessionState::Closed,
            Some("busy") => SessionState::Working,
            Some("idle") => SessionState::Idle,
            Some("waiting") => SessionState::WaitingForUser(agent.waiting_for.clone().unwrap_or_default()),
            Some(other) => SessionState::Unknown(format!("`claude agents` 가 모르는 상태 {other:?} 를 냈다")),
        })
    }

    fn stop(&self, row: &SessionRow) -> Result<(), SessionError> {
        let session = match self.agent(row)? {
            Some(agent) if agent.status.is_some() => agent.session.clone(),
            _ => return Ok(()),
        };
        self.call().finished([NAME, "stop", &session].map(str::to_string).to_vec(), QUERY_TIMEOUT).map(|_| ())
    }

    /// PM 의 지금 방식을 물려준다. 모르거나 계획만 세우는 방식이면 기본값이다.
    fn permission(&self, of_pm: Option<&str>) -> Option<String> {
        Some(of_pm.filter(|mode| *mode != PLAN_PERMISSION).unwrap_or(DEFAULT_PERMISSION).to_string())
    }

    fn open_command(&self, row: &SessionRow) -> Option<String> {
        (!row.session.is_empty()).then(|| format!("{NAME} attach {}", short(&row.session)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 실제 `claude agents --json --all`(2.1.357)의 꼴 — 일하는 중, 쉼(기다리는 훅이 돎), 허용 대기, 멈춤, 터미널 세션.
    const AGENTS: &str = include_str!("../../tests/fixtures/claude_agents.json");

    #[test]
    fn agents_are_read_from_the_shipped_shape() {
        let agents = read_agents(AGENTS).unwrap();
        let statuses: Vec<Option<&str>> = agents.iter().map(|agent| agent.status.as_deref()).collect();
        assert_eq!(statuses, [Some("busy"), Some("idle"), Some("waiting"), None, Some("idle")]);
        assert_eq!(agents[2].waiting_for.as_deref(), Some("permission prompt"));
        assert_eq!(read_agents(&format!("{{\"agents\": {AGENTS}}}")).unwrap().len(), 5);
        for bad in ["", "null", "{}", "[1]", "[{\"id\": \"a\"}]", "No agents\n"] {
            assert!(matches!(read_agents(bad), Err(SessionError::Unreadable(_))), "{bad}");
        }
    }
}
