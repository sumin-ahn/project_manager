//! OpenCode 의 세션 방법 (실제 `opencode` 2.3.2 로 확인한 동작에 맞춤).
//!
//! - 대화는 모두 뒤에서 도는 서비스에 있고 `opencode api` 로 다룬다. 글(`synthetic`)은 언제든 넣을 수 있고, 일하는 중이면 도구 사이에 읽는다.
//! - 꺼진 서비스는 `opencode api` 가 띄운다. 공급자의 열쇠는 서비스를 띄운 쪽의 환경에서 읽으므로, 그 부르기에만 부른 쪽의 환경을 그대로 준다.
//!   좁은 환경으로 띄우면 사용자의 다음 창이 모델을 부르지 못한다.
//! - 목록의 `directory` 와 `search` 는 걸러 주지 않는다. 답의 폴더와 제목을 직접 견주고 다음 쪽을 끝까지 본다.

use super::{session_env, session_title, watch_env, Call, Delivery, HarnessCan, Launch, SessionError, SessionHarness, SessionState, Turn};
use crate::ctx::Ctx;
use crate::paths::{display, resolve_lenient};
use crate::process::ChildEnv;
use pm_core::shell_render::shlex_quote;
use pm_core::worktree_records::SessionRow;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::cell::{Cell, OnceCell};
use std::path::Path;
use std::time::Duration;

pub(super) const NAME: &str = "opencode";
const API_TIMEOUT: Duration = Duration::from_secs(30);
const SESSIONS: &str = "/api/session";
/// PM 카드를 기본으로 정한 홈에서도 역할 세션이 그 카드로 돌지 않게 한다.
const AGENT: &str = "build";
const STOPPED: &str = "stopped";
const NOT_FOUND: &str = "HTTP 404";

fn text(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

fn object(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn unreadable(what: &str, answer: &str) -> SessionError {
    SessionError::Unreadable(format!("`opencode api` 의 {what} 답을 읽을 수 없다: {}", answer.trim()))
}

/// 답의 `data` 칸.
fn data(what: &str, answer: &str) -> Result<JValue, SessionError> {
    let value = loads(answer).map_err(|_| unreadable(what, answer))?;
    value.get("data").cloned().ok_or_else(|| unreadable(what, answer))
}

/// `<공급자>/<모델>` 을 가른다. 공급자가 없으면 까닭이다.
fn model_parts(model: &str) -> Result<(&str, &str), String> {
    let parts = model.split_once('/').filter(|(provider, id)| !provider.is_empty() && !id.is_empty());
    parts.ok_or_else(|| format!("OpenCode 의 모델 {model:?} 에 공급자가 없다. `<공급자>/<모델>` 로 적는다"))
}

/// 새 세션의 몸.
fn creation(launch: &Launch, home: &str) -> Result<JValue, SessionError> {
    let mut pairs = vec![("title", text(&launch.title)), ("agent", text(AGENT)), ("location", object(vec![("directory", text(home))]))];
    if let Some(model) = &launch.model {
        let (provider, id) = model_parts(model).map_err(SessionError::Launch)?;
        let mut chosen = vec![("providerID", text(provider)), ("id", text(id))];
        chosen.extend(launch.reasoning.as_deref().map(|reasoning| ("variant", text(reasoning))));
        pairs.push(("model", object(chosen)));
    }
    Ok(object(pairs))
}

/// 세션 하나의 답으로 안, 돌지 않는 세션의 상태.
fn resting_state(session: &JValue) -> SessionState {
    match session.get("outcome").and_then(JValue::as_str) {
        Some("failed") => {
            let error = session.get("error").map(|error| error.get("message").and_then(JValue::as_str).map_or_else(|| dumps(error, JsonLayout::OneLine), str::to_string));
            SessionState::Failed(error.unwrap_or_else(|| "OpenCode 가 까닭을 알려 주지 않았다. 창을 열어 본다".into()))
        }
        None | Some("succeeded" | "interrupted") => SessionState::Idle,
        Some(other) => SessionState::Unknown(format!("OpenCode 가 모르는 끝 {other:?} 을 냈다")),
    }
}

pub(super) struct Opencode<'a> {
    ctx: &'a Ctx<'a>,
    env: ChildEnv,
    /// 서비스가 켜져 있는가. 한 번 묻고, 부르기가 되면 켜진 것이다.
    running: Cell<Option<bool>>,
    active: OnceCell<JValue>,
}

impl<'a> Opencode<'a> {
    pub(super) fn new(ctx: &'a Ctx<'a>) -> Result<Opencode<'a>, SessionError> {
        Ok(Opencode { ctx, env: session_env(NAME, ctx.env, ctx.cwd)?, running: Cell::new(None), active: OnceCell::new() })
    }

    fn service_running(&self) -> Result<bool, SessionError> {
        if let Some(running) = self.running.get() {
            return Ok(running);
        }
        let answer = Call { ctx: self.ctx, env: &self.env }.finished([NAME, "service", "status"].map(str::to_string).to_vec(), API_TIMEOUT)?;
        let running = answer.trim() != STOPPED;
        self.running.set(Some(running));
        Ok(running)
    }

    fn api(&self, method: &str, path: &str, more: &[(&str, &str)]) -> Result<String, SessionError> {
        let service_env;
        let env = if self.service_running()? {
            &self.env
        } else {
            service_env = watch_env(self.ctx.env);
            &service_env
        };
        let mut argv = [NAME, "api", method, path].map(str::to_string).to_vec();
        argv.extend(more.iter().flat_map(|(option, value)| [option.to_string(), value.to_string()]));
        let answer = Call { ctx: self.ctx, env }.until_exit(argv, API_TIMEOUT)?;
        self.running.set(Some(true));
        Ok(answer)
    }

    fn send(&self, method: &str, path: &str, body: &JValue) -> Result<String, SessionError> {
        self.api(method, path, &[("--data", &dumps(body, JsonLayout::OneLine))])
    }

    fn say(&self, session: &str, line: &str) -> Result<(), SessionError> {
        self.send("POST", &format!("{SESSIONS}/{session}/synthetic"), &object(vec![("text", text(line))])).map(|_| ())
    }

    /// 만들거나 나눈 답의 세션 번호.
    fn created(&self, answer: &str) -> Result<String, SessionError> {
        let id = data("세션 만들기", answer)?.get("id").and_then(JValue::as_str).filter(|id| !id.is_empty()).map(str::to_string);
        id.ok_or_else(|| unreadable("세션 만들기", answer))
    }

    /// 새 세션에 이름과 첫 글을 준다. 되지 않으면 그 세션을 지운다. 지우지 못한 것은 처음 까닭에 덧붙인다.
    fn first_turn(&self, session: &str, title: Option<&str>, line: &str) -> Result<Turn, SessionError> {
        let path = format!("{SESSIONS}/{session}");
        let named = title.map_or(Ok(()), |title| self.send("PATCH", &path, &object(vec![("title", text(title))])).map(|_| ()));
        match named.and_then(|()| self.say(session, line)) {
            Ok(()) => Ok(Turn::ByHarness),
            Err(error) => match self.api("DELETE", &path, &[]) {
                Ok(_) => Err(error),
                Err(left) => Err(SessionError::Launch(format!("{error}. 만든 세션 {session} 도 지우지 못했다. {left}"))),
            },
        }
    }

    fn is_home(&self, session: &JValue) -> Result<bool, SessionError> {
        let Some(folder) = session.get("location").and_then(|location| location.get("directory")).and_then(JValue::as_str).map(Path::new) else { return Ok(false) };
        Ok(folder.is_absolute() && resolve_lenient(folder)? == resolve_lenient(&self.ctx.home.root)?)
    }

    /// 이 홈에서 제목이 같은 세션. 목록은 새것부터다.
    fn find_by_title(&self, title: &str) -> Result<Option<String>, SessionError> {
        let mut cursor: Option<String> = None;
        loop {
            let param = cursor.as_ref().map(|cursor| format!("cursor={cursor}"));
            let more: Vec<(&str, &str)> = param.iter().map(|param| ("--param", param.as_str())).collect();
            let answer = self.api("GET", SESSIONS, &more)?;
            let JValue::Arr(sessions) = data("목록", &answer)? else { return Err(unreadable("목록", &answer)) };
            for session in &sessions {
                if session.get("title").and_then(JValue::as_str) == Some(title) && self.is_home(session)? {
                    return Ok(session.get("id").and_then(JValue::as_str).map(str::to_string));
                }
            }
            let next = loads(&answer).ok().and_then(|answer| answer.get("cursor")?.get("next")?.as_str().map(str::to_string));
            // 마지막 쪽이다. 같은 자리를 다시 가리키면 더 볼 것이 없다.
            if sessions.is_empty() || next.is_none() || next == cursor {
                return Ok(None);
            }
            cursor = next;
        }
    }

    /// 이 행의 세션 번호. 등록 전이면 띄울 때 준 제목으로 찾는다.
    fn number(&self, row: &SessionRow) -> Result<Option<String>, SessionError> {
        if row.session.is_empty() {
            return self.find_by_title(&session_title(&row.task, &row.name));
        }
        Ok(Some(row.session.clone()))
    }

    /// 지금 턴이 도는 세션인가.
    fn is_active(&self, session: &str) -> Result<bool, SessionError> {
        if self.active.get().is_none() {
            let answer = self.api("GET", &format!("{SESSIONS}/active"), &[])?;
            let active @ JValue::Obj(_) = data("도는 목록", &answer)? else { return Err(unreadable("도는 목록", &answer)) };
            // 방금 비어 있음을 보았으므로 넣기는 실패하지 않는다.
            let _ = self.active.set(active);
        }
        Ok(self.active.get().expect("방금 채운 목록").get(session).is_some())
    }

    /// 허용이나 답을 기다리는 물음이 있는가.
    fn waiting_for(&self, session: &str) -> Result<Option<String>, SessionError> {
        for (kind, what) in [("permission", "도구 허용"), ("form", "물음")] {
            let answer = self.api("GET", &format!("{SESSIONS}/{session}/{kind}"), &[])?;
            match data(what, &answer)? {
                JValue::Arr(items) if items.is_empty() => {}
                JValue::Arr(_) => return Ok(Some(what.into())),
                _ => return Err(unreadable(what, &answer)),
            }
        }
        Ok(None)
    }
}

/// 없는 세션이라는 답인가.
fn is_missing(error: &SessionError) -> bool {
    matches!(error, SessionError::Failed { text, .. } if text.contains(NOT_FOUND))
}

impl SessionHarness for Opencode<'_> {
    fn can(&self, _row: &SessionRow) -> HarnessCan {
        HarnessCan { fork: true, reads_between_tools: true, wake_from_outside: true, delivery: Delivery::AnyTime, output_bytes: None }
    }

    fn start(&self, launch: &Launch, from: Option<&SessionRow>, line: &str) -> Result<Turn, SessionError> {
        let Some(from) = from else {
            let id = self.created(&self.send("POST", SESSIONS, &creation(launch, &display(&self.ctx.home.root))?)?)?;
            return self.first_turn(&id, None, line);
        };
        let id = self.created(&self.send("POST", &format!("{SESSIONS}/{}/fork", from.session), &object(Vec::new()))?)?;
        if id == from.session {
            return Err(SessionError::Launch(format!("대화가 나뉘지 않고 원래 세션 {id} 가 돌아왔다")));
        }
        self.first_turn(&id, Some(&launch.title), line)
    }

    fn wake(&self, row: &SessionRow, line: &str) -> Result<Turn, SessionError> {
        match self.say(&row.session, line) {
            Ok(()) => Ok(Turn::ByHarness),
            Err(error) if is_missing(&error) => Err(SessionError::Closed(format!("OpenCode 에 세션 {} 이 없다", row.session))),
            Err(error) => Err(error),
        }
    }

    fn state(&self, row: &SessionRow) -> Result<SessionState, SessionError> {
        // 서비스가 꺼져 있으면 도는 턴이 없다. 묻느라 서비스를 띄우지 않는다.
        if !self.service_running()? {
            return Ok(SessionState::Idle);
        }
        let Some(session) = self.number(row)? else { return Ok(SessionState::Closed) };
        if self.is_active(&session)? {
            return Ok(self.waiting_for(&session)?.map_or(SessionState::Working, SessionState::WaitingForUser));
        }
        match self.api("GET", &format!("{SESSIONS}/{session}"), &[]) {
            Ok(answer) => Ok(resting_state(&data("세션", &answer)?)),
            Err(error) if is_missing(&error) => Ok(SessionState::Closed),
            Err(error) => Err(error),
        }
    }

    fn stop(&self, row: &SessionRow) -> Result<(), SessionError> {
        if !self.service_running()? {
            return Ok(());
        }
        let Some(session) = self.number(row)? else { return Ok(()) };
        match self.api("POST", &format!("{SESSIONS}/{session}/interrupt"), &[]) {
            Err(error) if !is_missing(&error) => Err(error),
            _ => Ok(()),
        }
    }

    fn model_problem(&self, model: &str) -> Option<String> {
        model_parts(model).err()
    }

    fn open_command(&self, row: &SessionRow) -> Option<String> {
        (!row.session.is_empty()).then(|| format!("{NAME} {} -s {}", shlex_quote(&display(&self.ctx.home.root)), row.session))
    }

    /// 도구 명령은 도는 턴 안에서 불린다. 공용 서비스의 도는 목록에 자기 번호가 없으면 다른 서버(`--standalone`)에서 도는 창이라, 보낸 글이 그
    /// 창에 보이지 않는다.
    fn unreachable_reason(&self, session: &str) -> Result<Option<String>, SessionError> {
        if self.service_running()? && self.is_active(session)? {
            return Ok(None);
        }
        Ok(Some("이 창은 공용 OpenCode 서비스에서 돌지 않는다(`--standalone`). 보낸 메시지가 이 창에 닿지 않는다. `--standalone` 없이 새로 열어 같은 명령을 다시 부른다".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(model: Option<&str>, reasoning: Option<&str>) -> Launch {
        Launch { title: "main developer".into(), model: model.map(str::to_string), reasoning: reasoning.map(str::to_string), permission: None }
    }

    /// 서비스는 `XDG_STATE_HOME` 아래에 자기 자리를 적는다. 줄인 환경에 이 변수가 없으면 떠 있는 서비스를 찾지 못하고 하나 더 띄운다.
    #[test]
    fn the_narrowed_environment_finds_the_running_service() {
        let source = crate::session_harness::Env::from_pairs([("PATH", "/bin"), ("HOME", "/h"), ("XDG_STATE_HOME", "/state"), ("OTHER", "x")]);
        let env = crate::session_harness::session_env(NAME, &source, std::path::Path::new("/")).unwrap();
        let names: Vec<_> = env.iter().map(|(name, _)| name.to_string_lossy().into_owned()).collect();
        assert!(names.contains(&"XDG_STATE_HOME".to_string()) && !names.contains(&"OTHER".to_string()), "{names:?}");
    }

    #[test]
    fn creation_bodies() {
        let body = |launch: &Launch| creation(launch, "/h").map(|body| dumps(&body, JsonLayout::OneLine));
        assert_eq!(
            body(&launch(Some("ollama/glm-5.3:cloud"), Some("high"))).unwrap(),
            r#"{"title": "main developer", "agent": "build", "location": {"directory": "/h"}, "model": {"providerID": "ollama", "id": "glm-5.3:cloud", "variant": "high"}}"#
        );
        assert_eq!(body(&launch(Some("a/b/c"), None)).unwrap(), r#"{"title": "main developer", "agent": "build", "location": {"directory": "/h"}, "model": {"providerID": "a", "id": "b/c"}}"#);
        assert_eq!(body(&launch(None, None)).unwrap(), r#"{"title": "main developer", "agent": "build", "location": {"directory": "/h"}}"#);
        for bad in ["glm", "/glm", "ollama/"] {
            assert!(matches!(body(&launch(Some(bad), None)), Err(SessionError::Launch(text)) if text.contains("<공급자>/<모델>")), "{bad}");
        }
    }

    /// 깨진 답과 모르는 답은 쉼이나 닫힘이 아니라 읽지 못함이다.
    #[test]
    fn answers_without_data_are_unreadable() {
        for bad in ["", "null", "[]", "{}", "{\"dat", "HTTP 200\n"] {
            assert!(matches!(data("세션", bad), Err(SessionError::Unreadable(_))), "{bad}");
        }
        let state = |answer: &str| resting_state(&data("세션", answer).unwrap());
        assert_eq!(state(r#"{"data": {"outcome": "succeeded"}}"#), SessionState::Idle);
        assert_eq!(state(r#"{"data": {"outcome": "interrupted"}}"#), SessionState::Idle);
        assert_eq!(state(r#"{"data": {}}"#), SessionState::Idle);
        assert!(matches!(state(r#"{"data": {"outcome": "paused"}}"#), SessionState::Unknown(_)));
        assert!(matches!(state(r#"{"data": {"outcome": "failed"}}"#), SessionState::Failed(_)));
        assert_eq!(state(r#"{"data": {"outcome": "failed", "error": {"message": "한도"}}}"#), SessionState::Failed("한도".into()));
        let failed = |text: &str| is_missing(&SessionError::Failed { code: 1, text: text.into() });
        assert!(failed("HTTP 404 Not Found") && !failed("HTTP 500 x") && !failed(""));
    }
}
