//! agy 의 세션 방법 (실제 `agy` 1.6.4 로 확인한 동작에 맞춤).
//!
//! - `pm` 이 띄운 세션은 메시지마다 창 없는 프로세스 하나다. 지켜보는 프로세스가 돌리고 끊는다. 설정은 `--settings` 의 파일로만 주고 사용자의
//!   agy 설정은 읽지도 쓰지도 않는다. 창 없는 실행은 상태줄을 돌리지 않아, 찬 정도는 답의 사용량으로 안다.
//! - 사용자가 연 세션은 밖에서 깨울 길이 없다. 세션이 뒤에서 돌리는 `pm session inbox --wait` 가 메시지를 받고, 일하는 중인지는 훅이 `.turn` 에
//!   적는다.

use super::{by_pm, read_turn, session_env, stop_turn, turn_state, Call, Delivery, HarnessCan, Launch, SessionError, SessionHarness, SessionState, Turn};
use crate::ctx::Ctx;
use crate::fs::{is_absent, read_bytes, write_atomic_shared, FsError};
use crate::paths::{agy_settings_file, display, resolve_lenient};
use crate::process::ChildEnv;
use pm_core::agy_session_rules::{settings_text, turn_argv, turn_failure, turn_input, turn_used_pct, AGY_COMPACT_ENV, AGY_COMPACT_TOKENS};
use pm_core::bootstrap_report::posix_path_text;
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::shell_render::shlex_quote;
use pm_core::worktree_records::SessionRow;

pub(super) const NAME: &str = "agy";
/// 도구 출력은 약 10,240자에서 앞쪽이 잘린다. 한글이 든 글도 잘리지 않게 바이트로 센다.
const OUTPUT_BYTES: usize = 9_000;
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
        let delivery = if by_pm(row) { Delivery::ByWatcher } else { Delivery::ByCommand };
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
            return Err(SessionError::Closed("사용자가 연 agy 는 밖에서 깨울 수 없다".into()));
        }
        self.turn(row.model.as_deref(), Some(&row.session), line)
    }

    fn state(&self, row: &SessionRow) -> Result<SessionState, SessionError> {
        if by_pm(row) {
            return Ok(turn_state(&self.ctx.home, row.id)?);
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

    fn used_pct(&self, session: &str, stdout: &str) -> Option<i64> {
        turn_used_pct(stdout, session)
    }

    fn turn_error(&self, code: i32, stdout: &str, stderr: &str) -> Option<String> {
        turn_failure(code, stdout, stderr)
    }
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
        assert_eq!(agy.can(&users).delivery, Delivery::ByCommand);
        assert_eq!(agy.open_command(&mine).unwrap(), format!("cd {}\nagy --conversation c1", shlex_quote(&display(&home.root))));
        assert_eq!(agy.open_command(&SessionRow { session: String::new(), ..mine.clone() }), None);
        assert_eq!(agy.values_problem("delegate.developer", "m", None), None);
        let refused = agy.values_problem("delegate.developer.order.hard", "m", Some("high")).unwrap();
        assert!(refused.contains("(지금 high)") && refused.contains("`pm config apply --set delegate.developer.order.hard.reasoning=`"), "{refused}");

        assert_eq!((agy.state(&mine).unwrap(), agy.state(&users).unwrap()), (SessionState::Idle, SessionState::Idle));
        write_turn(&home, 3, true, None).unwrap();
        assert!(matches!(agy.state(&mine), Ok(SessionState::Failed(_))), "지켜보는 프로세스가 사라졌다");
        assert_eq!(agy.state(&users).unwrap(), SessionState::Working);
        write_turn(&home, 3, false, None).unwrap();
        assert_eq!(agy.state(&users).unwrap(), SessionState::Idle);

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
}
