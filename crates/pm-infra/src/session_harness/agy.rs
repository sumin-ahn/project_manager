//! agy 의 세션 방법 (실제 `agy` 1.6.4 로 확인한 동작에 맞춤).
//!
//! - `pm` 이 띄운 세션은 메시지마다 창 없는 프로세스 하나다. 지켜보는 프로세스가 돌리고 끊는다. 설정은 `--settings` 의 파일로만 주고 사용자의
//!   agy 설정은 읽지도 쓰지도 않는다. 창 없는 실행은 상태줄을 돌리지 않아, 찬 정도는 답의 사용량으로 안다.
//! - 사용자가 연 세션은 그 창이 도구 명령에 준 주소와 접속 열쇠가 있어야 글을 넣을 수 있다. 창 안에서 뜬 배달 프로세스(`session_delivery`)가
//!   `agy agentapi send-message` 로 넣는다(실제 1.6.7). 일하는 중인지는 훅이 `.turn` 에 적는다.

use super::{by_pm, last_text_line, read_turn, session_env, stop_turn, turn_state, Call, Delivery, HarnessCan, Launch, SessionError, SessionHarness, SessionState, Turn};
use crate::ctx::Ctx;
use crate::fs::{is_absent, read_bytes, write_atomic_shared, FsError};
use crate::paths::{agy_settings_file, display, resolve_lenient};
use crate::process::ChildEnv;
use crate::session_store::is_agy_env;
use crate::session_wake::waiter_present;
use pm_core::agy_session_rules::{message_sent, send_argv, send_error, settings_text, turn_argv, turn_failure, turn_input, turn_used_pct, AGY_COMPACT_ENV, AGY_COMPACT_TOKENS};
use pm_core::bootstrap_report::posix_path_text;
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::shell_render::shlex_quote;
use pm_core::worktree_records::{OpenedBy, SessionRow};
use std::ffi::OsStr;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub(super) const NAME: &str = "agy";
/// 도구 출력은 약 10,240자에서 앞쪽이 잘린다. 한글이 든 글도 잘리지 않게 바이트로 센다.
const OUTPUT_BYTES: usize = 9_000;
/// 주 대화의 번호. 이것이 있는 환경의 `pm` 은 그 세션의 명령이다.
const ROOT_CONVERSATION: &str = "ANTIGRAVITY_ROOT_CONVERSATION_ID";
/// 명령을 부른 대화의 번호. 서브에이전트면 주 대화와 다르다.
const CONVERSATION: &str = "ANTIGRAVITY_CONVERSATION_ID";
/// 창이 듣는 주소(`host:port`).
const ADDRESS: &str = "ANTIGRAVITY_LS_ADDRESS";
/// 창의 접속 열쇠. 값은 환경 밖에 두지 않는다.
const KEY: &str = "ANTIGRAVITY_CSRF_TOKEN";
const PROGRAM: &str = "ANTIGRAVITY_AGENTAPI_EXE";
/// 창에 글을 넣을 때 쓰는 이름들.
const WINDOW_ENV: [&str; 3] = [ADDRESS, KEY, PROGRAM];
/// 글을 넣는 명령의 시간 상한. 도구 명령이 도는 창도 1초 안에 답한다.
const SEND_LIMIT: Duration = Duration::from_secs(20);
const CONNECT_LIMIT: Duration = Duration::from_secs(2);
const NO_FORK: &str = "agy 의 대화는 나눌 수 없다";

pub(super) struct Agy<'a> {
    ctx: &'a Ctx<'a>,
    env: ChildEnv,
}

impl<'a> Agy<'a> {
    pub(super) fn new(ctx: &'a Ctx<'a>) -> Result<Agy<'a>, SessionError> {
        let mut env = session_env(NAME, ctx.env, ctx.cwd)?;
        env.push((AGY_COMPACT_ENV.into(), AGY_COMPACT_TOKENS.to_string().into()));
        Ok(Agy { ctx, env })
    }

    /// 설정 파일을 맞춘 뒤 턴 하나를 띄운다.
    fn turn(&self, model: Option<&str>, conversation: Option<&str>, line: &str) -> Result<Turn, SessionError> {
        self.keep_settings()?;
        let argv = turn_argv(&posix_path_text(&agy_settings_file(&self.ctx.home)), model, conversation);
        Ok(Turn::ByProcess(Call { ctx: self.ctx, env: &self.env }.begin(argv, &turn_input(line))?))
    }

    /// 환경의 값 하나. 빈 글은 없는 것이다. UTF-8 이 아닌 값의 오류 글에는 값이 담기므로 글로 바꾸지 않고 돌려준다.
    fn given(&self, name: &str) -> Option<&OsStr> {
        self.ctx.env.get_os(name).filter(|value| !value.is_empty())
    }

    /// 이 명령이 주 대화 `session` 의 창에서 돌았는가.
    fn in_window_of(&self, session: &str) -> bool {
        self.given(ROOT_CONVERSATION).or_else(|| self.given(CONVERSATION)).is_some_and(|own| own == session)
    }

    /// 사용자가 연 창에 `line` 을 넣는다.
    fn send(&self, row: &SessionRow, line: &str) -> Result<Turn, SessionError> {
        let Some(mut env) = self.inside_env(row)? else { return Err(SessionError::Closed("사용자가 연 agy 는 그 창 밖에서 깨울 수 없다".into())) };
        // 도구 명령의 환경과 같게 한다.
        env.push((ROOT_CONVERSATION.into(), row.session.clone().into()));
        let program = self.ctx.env.get(PROGRAM)?.unwrap_or_default();
        let argv = send_argv(program, &row.session, line);
        let output = match (Call { ctx: self.ctx, env: &env }).outputs(argv, SEND_LIMIT, false) {
            Ok((stdout, _)) if message_sent(&stdout) => return Ok(Turn::ByHarness),
            Ok((stdout, stderr)) => format!("{stdout}\n{stderr}"),
            Err(SessionError::Failed { text, .. }) => text,
            Err(error) => return Err(error),
        };
        let key = self.given(KEY).map(OsStr::to_string_lossy).unwrap_or_default();
        Err(SessionError::Launch(format!("agy 가 메시지를 받지 않았다: {}", send_error(&output, &key))))
    }

    /// 설정 파일의 내용이 다르면 통째로 바꿔 쓴다. 홈과 OS 가 내용을 정하므로 여러 세션이 함께 써도 같다.
    fn keep_settings(&self) -> Result<(), EngineError> {
        let path = agy_settings_file(&self.ctx.home);
        let text = settings_text(Os::CURRENT, &display(&resolve_lenient(&self.ctx.home.root)?));
        match read_bytes(&path) {
            Ok(bytes) if bytes == text.as_bytes() => return Ok(()),
            Err(FsError::Io { error, .. }) if !is_absent(&error) => return Err(FsError::io(error, &path).into()),
            _ => {}
        }
        Ok(write_atomic_shared(&path, text.as_bytes())?)
    }
}

impl SessionHarness for Agy<'_> {
    fn can(&self, row: &SessionRow) -> HarnessCan {
        let delivery = if by_pm(row) { Delivery::ByWatcher } else { Delivery::FromInside };
        HarnessCan { fork: false, delivery, output_bytes: Some(OUTPUT_BYTES) }
    }

    fn start(&self, launch: &Launch, from: Option<&SessionRow>, line: &str) -> Result<Turn, SessionError> {
        if from.is_some() {
            return Err(SessionError::Launch(NO_FORK.into()));
        }
        self.turn(launch.model.as_deref(), None, line)
    }

    fn wake(&self, row: &SessionRow, line: &str) -> Result<Turn, SessionError> {
        if !by_pm(row) {
            return self.send(row, line);
        }
        self.turn(row.model.as_deref(), Some(&row.session), line)
    }

    fn state(&self, row: &SessionRow) -> Result<SessionState, SessionError> {
        if by_pm(row) {
            return Ok(turn_state(&self.ctx.home, row.id)?);
        }
        // 배달 프로세스는 창과 함께 끝난다. 없으면 창이 닫혔거나 메시지가 닿지 않는 창이다.
        if !waiter_present(&self.ctx.home, row.id)? {
            return Ok(SessionState::Closed);
        }
        Ok(match read_turn(&self.ctx.home, row.id)? {
            Some((true, _)) => SessionState::Working,
            _ => SessionState::Idle,
        })
    }

    fn stop(&self, row: &SessionRow) -> Result<(), SessionError> {
        stop_turn(&self.ctx.home, row.id)
    }

    /// 여는 폴더를 받는 인자가 없어 두 줄이다.
    fn open_command(&self, row: &SessionRow) -> Option<String> {
        (!row.session.is_empty()).then(|| format!("cd {}\n{NAME} --conversation {}", shlex_quote(&display(&self.ctx.home.root)), row.session))
    }

    fn values_problem(&self, settings: &str, _model: &str, reasoning: Option<&str>) -> Option<String> {
        reasoning.map(|value| {
            format!("agy 는 추론 값을 받지 않는다(지금 {value}). 모델 이름이 추론까지 정한다. `pm config apply --set {settings}.reasoning=` 로 비운다")
        })
    }

    /// `pm` 이 띄운 세션에는 창이 없다. 등록할 때 묻고, 배달 프로세스는 창이 닫혔는지 아는 데에도 쓴다.
    fn unreachable_reason(&self, session: &str, opened_by: OpenedBy) -> Result<Option<String>, SessionError> {
        if opened_by == OpenedBy::Pm {
            return Ok(None);
        }
        if let Some(name) = WINDOW_ENV.into_iter().find(|name| self.given(name).is_none()) {
            return Ok(Some(format!("이 명령의 환경에 {name} 이 없어 이 창에 메시지를 넣을 수 없다. agy 를 새 판으로 올리고 창을 다시 열어 같은 명령을 부른다")));
        }
        if !self.in_window_of(session) {
            return Ok(Some(format!("이 명령이 대화 {session} 의 창에서 돌지 않아 메시지를 넣을 수 없다. 그 창의 도구에서 같은 명령을 다시 부른다")));
        }
        let address = self.given(ADDRESS).map(OsStr::to_string_lossy).unwrap_or_default();
        Ok((!answers_at(&address)).then(|| format!("agy 의 창({})에 닿지 않아 메시지를 넣을 수 없다. 도구 명령이 샌드박스 안에서 돌면 밖에서 돌게 한 뒤 같은 명령을 다시 부른다", last_text_line(&address))))
    }

    /// agy 의 허용 목록에 창이 준 `ANTIGRAVITY_*` 를 더한 것. 주 대화의 번호는 뺀다. 있으면 배달 프로세스의 `pm` 이 그 세션의 명령으로 보인다.
    fn inside_env(&self, row: &SessionRow) -> Result<Option<ChildEnv>, SessionError> {
        if by_pm(row) || row.session.is_empty() || !self.in_window_of(&row.session) || WINDOW_ENV.iter().any(|name| self.given(name).is_none()) {
            return Ok(None);
        }
        let conversation = |name: &OsStr| [ROOT_CONVERSATION, CONVERSATION].iter().any(|number| name.eq_ignore_ascii_case(number));
        let mut env: ChildEnv = self.env.iter().filter(|(name, _)| name != AGY_COMPACT_ENV).cloned().collect();
        env.extend(self.ctx.env.iter().filter(|(name, _)| is_agy_env(name) && !conversation(name)).map(|(name, value)| (name.to_os_string(), value.to_os_string())));
        // 서브에이전트의 도구 명령에서 불렸어도 주 대화에 넣는다.
        env.push((CONVERSATION.into(), row.session.clone().into()));
        Ok(Some(env))
    }

    fn used_pct(&self, session: &str, stdout: &str) -> Option<i64> {
        turn_used_pct(stdout, session)
    }

    fn turn_error(&self, code: i32, stdout: &str, stderr: &str) -> Option<String> {
        turn_failure(code, stdout, stderr)
    }
}

/// 창이 `address`(`host:port`)에서 듣고 있는가. 풀리지 않는 주소는 닿지 않는 것이다.
fn answers_at(address: &str) -> bool {
    address.to_socket_addrs().is_ok_and(|mut found| found.any(|at| TcpStream::connect_timeout(&at, CONNECT_LIMIT).is_ok()))
}

#[cfg(test)]
mod tests {
    use super::super::write_turn;
    use super::*;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;
    use pm_core::worktree_records::OpenedBy;
    use std::ffi::OsString;

    /// 띄운 쪽마다의 답, 여는 명령, 추론 값의 거절, 자식 환경. PATH 가 비어 있어 아무것도 띄우지 못한다.
    #[test]
    fn answers_follow_who_opened_the_session() {
        let folder = TempDir::new();
        let home = home_at(folder.path(), None, None).unwrap();
        let empty = folder.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let login = ["GEMINI_API_KEY", "SSH_CLIENT", "SSH_CONNECTION", "SSH_TTY"];
        let names = ["PATH", "SystemRoot", "ComSpec", "TEMP", "TMPDIR", AGY_COMPACT_ENV, "ANTIGRAVITY_ROOT_CONVERSATION_ID", "CLAUDE_CONFIG_DIR"];
        let env = crate::env::Env::from_pairs(names.into_iter().chain(login).map(|name| (OsString::from(name), empty.clone().into_os_string())));
        let git = crate::git::RealGit::new(&env).unwrap();
        let sink = || crate::out::Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: crate::out::Encoding::Utf8 };
        let out = crate::out::Out::new(sink(), sink());
        let ctx = Ctx { home: home.clone(), cwd: &home.root, env: &env, git: &git, out: &out, clock: &crate::clock::SystemClock };
        let agy = Agy::new(&ctx).unwrap();
        let names: Vec<&str> = agy.env.iter().filter_map(|(name, _)| name.to_str()).collect();
        assert_eq!(names.iter().filter(|name| **name == AGY_COMPACT_ENV).count(), 1);
        assert!(agy.env.contains(&(AGY_COMPACT_ENV.into(), "200000".into())), "{names:?}");
        // agy 는 SSH 로 접속한 환경인지에 따라 다른 자리에서 로그인을 찾는다.
        assert!(login.iter().all(|name| names.contains(name)), "{names:?}");
        assert!(!names.iter().any(|name| name.starts_with("ANTIGRAVITY") || name.starts_with("CLAUDE")), "{names:?}");

        let mine = SessionRow { id: 3, session: "c1".into(), ..SessionRow::new("main", "developer", NAME, OpenedBy::Pm, "t".into()) };
        let users = SessionRow { opened_by: OpenedBy::User, ..mine.clone() };
        assert_eq!(agy.can(&mine), HarnessCan { fork: false, delivery: Delivery::ByWatcher, output_bytes: Some(9_000) });
        assert_eq!(agy.can(&users).delivery, Delivery::FromInside);
        assert_eq!(agy.open_command(&mine).unwrap(), format!("cd {}\nagy --conversation c1", shlex_quote(&display(&home.root))));
        assert_eq!(agy.open_command(&SessionRow { session: String::new(), ..mine.clone() }), None);
        assert_eq!(agy.values_problem("delegate.developer", "m", None), None);
        let refused = agy.values_problem("delegate.developer.order.hard", "m", Some("high")).unwrap();
        assert!(refused.contains("(지금 high)") && refused.contains("`pm config apply --set delegate.developer.order.hard.reasoning=`"), "{refused}");

        assert_eq!((agy.state(&mine).unwrap(), agy.state(&users).unwrap()), (SessionState::Idle, SessionState::Closed));
        let held = crate::fs::try_hold(&crate::paths::session_file(&home, 3, "wait.lock")).unwrap().unwrap();
        assert_eq!(agy.state(&users).unwrap(), SessionState::Idle);
        write_turn(&home, 3, true, None).unwrap();
        assert!(matches!(agy.state(&mine), Ok(SessionState::Failed(_))), "지켜보는 프로세스가 사라졌다");
        assert_eq!(agy.state(&users).unwrap(), SessionState::Working);
        write_turn(&home, 3, false, None).unwrap();
        assert_eq!(agy.state(&users).unwrap(), SessionState::Idle);
        drop(held);

        let settings = agy_settings_file(&home);
        assert!(matches!(agy.wake(&users, "글"), Err(SessionError::Closed(_))));
        let launch = Launch { title: "t".into(), model: None, reasoning: None, permission: None };
        assert!(matches!(agy.start(&launch, Some(&mine), "글"), Err(SessionError::Launch(text)) if text == NO_FORK));
        assert!(!settings.exists());
        assert!(matches!(agy.start(&launch, None, "글"), Err(SessionError::Launch(text)) if text.contains("`agy` 를 띄우지 못했다")));
        let expected = settings_text(Os::CURRENT, &display(&resolve_lenient(&home.root).unwrap()));
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), expected);
        // 같은 내용이면 다시 쓰지 않고, 다르면 통째로 바꾼다.
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        std::fs::File::options().write(true).open(&settings).unwrap().set_modified(old).unwrap();
        agy.keep_settings().unwrap();
        assert_eq!(std::fs::metadata(&settings).unwrap().modified().unwrap(), old);
        std::fs::write(&settings, "{}").unwrap();
        agy.keep_settings().unwrap();
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), expected);
        std::fs::remove_file(&settings).unwrap();
        std::fs::create_dir(&settings).unwrap();
        assert!(matches!(agy.wake(&mine, "글"), Err(SessionError::Engine(_))));
    }

    fn with_env<T>(pairs: &[(&str, &str)], ask: impl FnOnce(&Agy) -> T) -> T {
        let folder = TempDir::new();
        let home = home_at(folder.path(), None, None).unwrap();
        let empty = folder.path().join("empty").into_os_string();
        let base = ["PATH", "SystemRoot", "ComSpec", "TEMP", "TMPDIR", "PROVIDER_KEY"].map(|name| (OsString::from(name), empty.clone()));
        let env = crate::env::Env::from_pairs(base.into_iter().chain(pairs.iter().map(|(name, value)| (OsString::from(*name), OsString::from(*value)))));
        let git = crate::git::RealGit::new(&env).unwrap();
        let sink = || crate::out::Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: crate::out::Encoding::Utf8 };
        let out = crate::out::Out::new(sink(), sink());
        let ctx = Ctx { home: home.clone(), cwd: &home.root, env: &env, git: &git, out: &out, clock: &crate::clock::SystemClock };
        let agy = Agy::new(&ctx).unwrap();
        ask(&agy)
    }

    /// 창의 환경은 그 대화를 사용자가 연 창 안에서만, 이름이 모두 있을 때만 나온다. 등록은 그 창에 닿을 때만 된다.
    #[test]
    fn the_window_is_known_only_from_inside() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let full = [(ROOT_CONVERSATION, "c1"), (CONVERSATION, "sub"), (ADDRESS, address.as_str()), (KEY, "k"), (PROGRAM, "/b/agy"), ("ANTIGRAVITY_OTHER", "o")];
        let without = |name: &str| full.iter().copied().filter(|(own, _)| *own != name).collect::<Vec<_>>();
        let with = |name: &'static str, value: &'static str| without(name).into_iter().chain([(name, value)]).collect::<Vec<_>>();
        let users = SessionRow { id: 3, session: "c1".into(), ..SessionRow::new("main", "developer", NAME, OpenedBy::User, "t".into()) };
        let launched = SessionRow { opened_by: OpenedBy::Pm, ..users.clone() };
        let other = SessionRow { session: "c2".into(), ..users.clone() };
        let unnamed = SessionRow { session: String::new(), ..users.clone() };

        with_env(&full, |agy| {
            let env = agy.inside_env(&users).unwrap().unwrap();
            let value = |name: &str| env.iter().filter(|(own, _)| own == name).map(|(_, value)| value.to_str().unwrap().to_string()).collect::<Vec<_>>();
            assert_eq!(value(CONVERSATION), ["c1"], "서브에이전트에서 불렸어도 주 대화다");
            assert_eq!([value(ADDRESS), value(KEY), value(PROGRAM), value("ANTIGRAVITY_OTHER")], [[address.as_str()], ["k"], ["/b/agy"], ["o"]]);
            assert!([ROOT_CONVERSATION, "PROVIDER_KEY", AGY_COMPACT_ENV].iter().all(|name| value(name).is_empty()));
            for outside in [&launched, &other, &unnamed] {
                assert!(agy.inside_env(outside).unwrap().is_none(), "{outside:?}");
            }
            assert_eq!(agy.unreachable_reason("c1", OpenedBy::User).unwrap(), None);
            assert!(agy.unreachable_reason("c2", OpenedBy::User).unwrap().unwrap().contains("대화 c2 의 창에서 돌지 않아"));
            // 실행 파일이 없으면 까닭이고, 까닭에 열쇠가 없다.
            assert!(matches!(agy.wake(&users, "글"), Err(SessionError::Launch(text)) if text.contains("띄우지 못했다")));
        });
        // 배달 프로세스의 환경에는 주 대화의 번호가 없다.
        let delivering: Vec<_> = without(ROOT_CONVERSATION).into_iter().map(|(name, value)| (name, if name == CONVERSATION { "c1" } else { value })).collect();
        with_env(&delivering, |agy| {
            assert!(agy.inside_env(&users).unwrap().is_some());
            assert_eq!(agy.unreachable_reason("c1", OpenedBy::User).unwrap(), None);
        });
        for name in WINDOW_ENV {
            for pairs in [without(name), with(name, "")] {
                with_env(&pairs, |agy| {
                    assert!(agy.inside_env(&users).unwrap().is_none(), "{name}");
                    assert!(agy.unreachable_reason("c1", OpenedBy::User).unwrap().unwrap().contains(&format!("환경에 {name} 이 없어")));
                    assert_eq!(agy.unreachable_reason("c1", OpenedBy::Pm).unwrap(), None);
                });
            }
        }
        for bad in ["127.0.0.1", ":", "주소:x", "127.0.0.1:99999"] {
            with_env(&with(ADDRESS, bad), |agy| {
                let told = agy.unreachable_reason("c1", OpenedBy::User).unwrap().unwrap();
                assert!(told.starts_with(&format!("agy 의 창({bad})에 닿지 않아")), "{told}");
            });
        }
        // 방금 닫은 포트는 쓰지 않는다. 나란히 도는 시험이 띄우는 자식이 그 포트를 잠깐 물려받는다.
        with_env(&with(ADDRESS, "127.0.0.1:1"), |agy| assert!(agy.unreachable_reason("c1", OpenedBy::User).unwrap().is_some()));
        drop(listener);
    }
}
