//! Codex 의 세션 방법 (실제 `codex` 0.166.0 으로 확인한 동작에 맞춤).
//!
//! - `pm` 이 띄운 세션은 턴마다 `codex exec` 프로세스 하나다. 지켜보는 프로세스가 돌리고 끊는다. 주지 않은 값은 설정 파일의 값으로 돌아가므로
//!   폴더, 모델, 추론을 턴마다 모두 준다. 글은 표준 입력이다.
//! - 사용자가 띄운 세션에는 `codex queue` 로 보낸다. 턴이 시작되지 않아도 종료 0 이라 표준 오류의 경고로 가른다.
//! - 사용자가 `pm` 이 띄운 대화를 창으로 열어 두면 `exec resume` 이 돌지 않는다. 그 글은 `queue` 로 보내고, 다음 턴이 돌 때까지 상태를 모르는
//!   것으로 본다.

use super::{by_pm, failed_turn, last_text_line, session_env, stop_turn, turn_state, Call, Delivery, HarnessCan, Launch, SessionError, SessionHarness, SessionState, Turn};
use crate::ctx::Ctx;
use crate::harness::contract::fixed_reasoning_problem;
use crate::paths::display;
use crate::process::ChildEnv;
use pm_core::shell_render::shlex_quote;
use pm_core::worktree_records::SessionRow;
use pm_pycompat::pyjson::{loads, JValue};
use std::time::Duration;

pub(super) const NAME: &str = "codex";
const QUEUE_TIMEOUT: Duration = Duration::from_secs(30);
/// 도구 출력은 40,000바이트에서 가운데가 잘린다. 제목과 끝의 안내가 들 자리를 남긴다.
const OUTPUT_BYTES: usize = 36_000;
/// 다른 창이 그 대화를 쥐고 있다는 하네스의 글.
const ACTIVE_WRITER: &str = "already has an active writer";
/// 대화를 여는 서비스가 없다는 하네스의 글.
const NO_DAEMON: &str = "start a local daemon";
/// 창이 쥔 대화의 `.turn` 까닭.
const WINDOW_OPEN: &str = "사용자가 연 창이 이 대화를 쥐고 있다. 그 창에 보냈다";

enum TurnKind<'t> {
    New,
    Resume(&'t str),
    Fork(&'t str),
}

/// 턴 하나의 인자.
fn turn_args(model: Option<&str>, reasoning: Option<&str>, kind: TurnKind, home: &str) -> Vec<String> {
    let mut argv: Vec<String> = [NAME, "-a", "never", "-s", "workspace-write", "-c", "sandbox_workspace_write.network_access=true"].map(str::to_string).to_vec();
    if let Some(reasoning) = reasoning {
        argv.extend(["-c".into(), format!("model_reasoning_effort={reasoning}")]);
    }
    argv.extend(["-C".into(), home.into(), "exec".into()]);
    let from = match kind {
        TurnKind::New => None,
        TurnKind::Resume(session) => Some(("resume", session)),
        TurnKind::Fork(session) => Some(("fork", session)),
    };
    argv.extend(from.map(|(command, _)| command.to_string()));
    argv.extend(["--json".into(), "--skip-git-repo-check".into()]);
    if let Some(model) = model {
        argv.extend(["-m".into(), model.into()]);
    }
    argv.extend(from.map(|(_, session)| session.to_string()));
    argv.push("-".into());
    argv
}

/// 종료 0 인 `codex queue --resume` 의 표준 오류로 안 것. 줄은 언제나 남아 있다.
fn queue_reached(stderr: &str) -> Result<(), SessionError> {
    if stderr.contains(NO_DAEMON) {
        return Err(SessionError::Queued("줄을 남겼으나 Codex 서비스가 꺼져 있어 읽을 창이 있는지 모른다. 창을 열면 읽는다".into()));
    }
    Ok(())
}

pub(super) struct Codex<'a> {
    ctx: &'a Ctx<'a>,
    env: ChildEnv,
}

impl<'a> Codex<'a> {
    pub(super) fn new(ctx: &'a Ctx<'a>) -> Result<Codex<'a>, SessionError> {
        Ok(Codex { ctx, env: session_env(NAME, ctx.env, ctx.cwd)? })
    }

    fn call(&self) -> Call<'_> {
        Call { ctx: self.ctx, env: &self.env }
    }

    fn turn(&self, model: Option<&str>, reasoning: Option<&str>, kind: TurnKind, line: &str) -> Result<Turn, SessionError> {
        Ok(Turn::ByProcess(self.call().begin(turn_args(model, reasoning, kind, &display(&self.ctx.home.root)), line)?))
    }

    /// 창에 줄을 보낸다. 닫힌 대화면 서비스가 열어 턴을 돌린다.
    fn queue(&self, row: &SessionRow, line: &str) -> Result<(), SessionError> {
        let argv = [NAME, "queue", "--resume", "--thread", &row.session, "--message", line].map(str::to_string).to_vec();
        match self.call().outputs(argv, QUEUE_TIMEOUT, true) {
            Ok((_, stderr)) => queue_reached(&stderr),
            Err(SessionError::Failed { code, text }) => Err(SessionError::Closed(format!("Codex 세션 {} 에 닿지 않는다. 종료 {code}. {}", row.session, last_text_line(&text)))),
            Err(error) => Err(error),
        }
    }
}

impl SessionHarness for Codex<'_> {
    fn can(&self, row: &SessionRow) -> HarnessCan {
        let delivery = if by_pm(row) { Delivery::ByWatcher } else { Delivery::AnyTime };
        HarnessCan { fork: true, delivery, output_bytes: Some(OUTPUT_BYTES) }
    }

    fn values_problem(&self, settings: &str, _model: &str, reasoning: Option<&str>) -> Option<String> {
        fixed_reasoning_problem(NAME, settings, reasoning)
    }

    fn start(&self, launch: &Launch, from: Option<&SessionRow>, line: &str) -> Result<Turn, SessionError> {
        let kind = from.map_or(TurnKind::New, |from| TurnKind::Fork(&from.session));
        self.turn(launch.model.as_deref(), launch.reasoning.as_deref(), kind, line)
    }

    fn wake(&self, row: &SessionRow, line: &str) -> Result<Turn, SessionError> {
        if by_pm(row) {
            return self.turn(row.model.as_deref(), row.reasoning.as_deref(), TurnKind::Resume(&row.session), line);
        }
        self.queue(row, line).map(|()| Turn::ByHarness)
    }

    fn state(&self, row: &SessionRow) -> Result<SessionState, SessionError> {
        if !by_pm(row) {
            return Ok(SessionState::Unknown("사용자가 띄운 Codex 는 상태를 묻는 방법이 없다".into()));
        }
        Ok(match turn_state(&self.ctx.home, row.id)? {
            SessionState::Failed(reason) if reason == WINDOW_OPEN => SessionState::Unknown(format!("{WINDOW_OPEN}. 창을 닫은 뒤 메시지를 보내면 이어진다")),
            state => state,
        })
    }

    fn stop(&self, row: &SessionRow) -> Result<(), SessionError> {
        stop_turn(&self.ctx.home, row.id)
    }

    fn open_command(&self, row: &SessionRow) -> Option<String> {
        (!row.session.is_empty()).then(|| format!("{NAME} resume -C {} {}", shlex_quote(&display(&self.ctx.home.root)), row.session))
    }

    /// 표준 출력의 마지막 `turn.failed` 나 `error` 줄의 글, 없으면 표준 오류의 끝 줄.
    fn turn_error(&self, code: i32, stdout: &str, stderr: &str) -> Option<String> {
        if code != 0 && (stderr.contains(ACTIVE_WRITER) || stdout.contains(ACTIVE_WRITER)) {
            return Some(WINDOW_OPEN.into());
        }
        let told = stdout.lines().rev().filter_map(|line| loads(line).ok()).find_map(|event| {
            let text = match event.get("type").and_then(JValue::as_str)? {
                "turn.failed" => event.get("error")?.get("message"),
                "error" => event.get("message"),
                _ => None,
            };
            text.and_then(JValue::as_str).map(last_text_line)
        });
        failed_turn(code, told.unwrap_or_else(|| last_text_line(stderr)))
    }

    fn hand_to_window(&self, row: &SessionRow, error: &str, line: &str) -> Option<Result<(), SessionError>> {
        (error == WINDOW_OPEN && !row.session.is_empty()).then(|| self.queue(row, line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_core::worktree_records::OpenedBy;

    fn args(model: Option<&str>, reasoning: Option<&str>, kind: TurnKind) -> String {
        turn_args(model, reasoning, kind, "/h").join(" ")
    }

    /// 턴마다 폴더, 모델, 추론을 모두 주고, 글은 인자에 없다.
    #[test]
    fn turn_arguments() {
        let head = "codex -a never -s workspace-write -c sandbox_workspace_write.network_access=true";
        assert_eq!(args(Some("m"), Some("high"), TurnKind::New), format!("{head} -c model_reasoning_effort=high -C /h exec --json --skip-git-repo-check -m m -"));
        assert_eq!(args(Some("m"), Some("low"), TurnKind::Resume("t1")), format!("{head} -c model_reasoning_effort=low -C /h exec resume --json --skip-git-repo-check -m m t1 -"));
        assert_eq!(args(None, None, TurnKind::Fork("t1")), format!("{head} -C /h exec fork --json --skip-git-repo-check t1 -"));
    }

    /// 실패의 까닭은 표준 출력의 마지막 실패 줄에서, 없으면 표준 오류의 끝 줄에서 온다. 창이 쥔 대화는 실패가 아니라 상태를 모르는 것이다.
    #[test]
    fn turn_errors() {
        let folder = crate::tempdir::TempDir::new();
        let home = crate::paths::home_at(folder.path(), None, None).unwrap();
        let env = crate::env::Env::from_pairs(["PATH", "SystemRoot", "ComSpec", "TEMP"].map(|name| (std::ffi::OsString::from(name), folder.path().as_os_str().to_os_string())));
        let git = crate::git::RealGit::new(&env).unwrap();
        let sink = || crate::out::Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: crate::out::Encoding::Utf8 };
        let out = crate::out::Out::new(sink(), sink());
        let ctx = Ctx { home: home.clone(), cwd: &home.root, env: &env, git: &git, out: &out, clock: &crate::clock::SystemClock };
        let codex = Codex::new(&ctx).unwrap();
        assert_eq!(codex.turn_error(0, r#"{"type": "error", "message": "다시 부른다"}"#, "글"), None);
        let failed = "{\"type\": \"error\", \"message\": \"앞\"}\n깨진 줄\n{\"type\": \"turn.failed\", \"error\": {\"message\": \"한도 초과\"}}\n";
        assert_eq!(codex.turn_error(1, failed, "끝").as_deref(), Some("종료 1. 한도 초과"));
        assert_eq!(codex.turn_error(1, "{}", "앞\n끝\n").as_deref(), Some("종료 1. 끝"));
        let open = codex.turn_error(1, "", "Error: thread t1 already has an active writer").unwrap();
        let row = SessionRow { id: 3, session: "t1".into(), ..SessionRow::new("main", "developer", NAME, OpenedBy::Pm, "t".into()) };
        super::super::write_turn(&home, 3, false, Some(&open)).unwrap();
        assert!(matches!(codex.state(&row), Ok(SessionState::Unknown(_))));
        assert!(codex.hand_to_window(&row, "종료 1", "줄").is_none());
        assert!(matches!(codex.state(&SessionRow { opened_by: OpenedBy::User, ..row }), Ok(SessionState::Unknown(_))));
    }

    /// 실제로 나온 경고 넷.
    #[test]
    fn queue_warnings() {
        let aliases = "WARNING: proceeding, even though we could not create PATH aliases: Refusing to create helper binaries";
        assert!(queue_reached("").is_ok());
        assert!(queue_reached(aliases).is_ok());
        assert!(queue_reached("Warning: message was queued, but could not resume thread t1: thread already has an active writer").is_ok());
        assert!(matches!(queue_reached(&format!("{aliases}\nWarning: message was queued, but could not resume thread t1: start a local daemon first")), Err(SessionError::Queued(_))));
    }
}
