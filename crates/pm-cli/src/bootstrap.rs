//! `pm bootstrap --task <이름> [--json] [--force]` — 세션 시작 부트스트랩 (Python `pm_bootstrap.py`·`cli/bootstrap.build_parser`·`_main`).
//!
//! 차례: 인자 해석(clap) → 홈 찾기(뿌리) → 사본 홈 확인(`[중단·0단계]`, `dispatch::pin_home` 이 판 고정 확인 앞에서) → task 이름
//! 검사(등록 저장소 예약 이름까지, 거절은 해석 오류 2) → Ctrl+C 처리기 → `pm_infra::bootstrap::run_bootstrap`. board 조회는 같은 프로세스에서 `pm board list`·
//! `pm board lint --blocking` 을 부르고 표준 출력 뒤 표준 오류를 버퍼로 받는다(5단계 P3). `--with-pytest` 는 없는 인자다.

use crate::board::list_tickets;
use crate::board_lint::cmd_lint;
use crate::cli::{flag, value, LintArgs, ListArgs, PmCommand};
use crate::session_cmd::{keep_delivery, show_next_for_pm, show_other, show_unread, watch_over};
use clap::error::ErrorKind;
use clap::{ArgMatches, Command};
use pm_core::areas_rules::registered_repos;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::identity_args::validate_task_name;
use pm_core::platform::Os;
use pm_core::session_rules::PM_NAME;
use pm_infra::bootstrap::{run_bootstrap, BoardOutput, BoardRead, BootstrapRequest};
use pm_infra::ctx::Ctx;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::process::InterruptGuard;
use pm_infra::session_board::records_of;
use pm_infra::stores::areas_rows;
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::rc::Rc;

const NAME: &str = "bootstrap";

/// `pm bootstrap` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapArgs {
    pub task: String,
    pub json: bool,
    pub force: bool,
}

/// 하위 명령 정의(설명 글은 Python 파서의 글을 옮기되 바이트를 맞추지 않는다).
pub fn bootstrap_command() -> Command {
    Command::new(NAME)
        .about("이 세션을 task 의 PM 으로 등록하고 지금 상태와 할 일을 보인다.")
        .arg(
            value("task")
                .long("task")
                .value_name("이름")
                .required(true)
                .help("PM 을 맡을 task. 없으면 만든다"),
        )
        .arg(flag("json", "json").help("프로그램이 읽을 JSON 으로 낸다"))
        .arg(flag("force", "force").help("다른 세션이 연 task 를 이어받는다. 사용자가 그러라고 했을 때만 준다"))
}

pub fn parse_bootstrap(matches: &ArgMatches) -> PmCommand {
    PmCommand::Bootstrap(BootstrapArgs {
        task: matches.get_one::<String>("task").cloned().expect("필수 인자"),
        json: matches.get_flag("json"),
        force: matches.get_flag("force"),
    })
}

/// task 이름 거절을 `pm bootstrap` 의 해석 오류(종료 코드 2)로 쓴다.
fn name_error(ctx: &Ctx, message: &str) -> Exit {
    let mut root = crate::cli::command();
    root.build();
    let sub = root.find_subcommand_mut(NAME).expect("등록한 하위 명령");
    let error = sub.error(ErrorKind::ValueValidation, message);
    crate::report_parse_error(&error, ctx.out)
}

/// 표준 출력·오류를 모으는 메모리.
#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn sink(&self) -> Sink {
        Sink { writer: Box::new(self.clone()), terminal: false, encoding: Encoding::Utf8 }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

/// 같은 프로세스의 board 명령 하나 — 출력은 버퍼로 받고 `표준 출력 + 표준 오류` 를 돌려준다.
fn board_read(ctx: &Ctx, read: BoardRead) -> Result<BoardOutput, PmError> {
    let (stdout, stderr) = (Captured::default(), Captured::default());
    let out = Out::new(stdout.sink(), stderr.sink());
    let inner = Ctx { home: ctx.home.clone(), cwd: ctx.cwd, env: ctx.env, git: ctx.git, out: &out, clock: ctx.clock };
    let exit = match read {
        BoardRead::List { status, task } => list_tickets(
            &inner,
            &ListArgs { status: status.map(str::to_string), tag: None, mine: false, all: false, task: Some(task.to_string()), json: false },
            // 시작은 목록에서 티켓의 줄만 읽는다.
            false,
        )?,
        BoardRead::LintBlocking => cmd_lint(&inner, &LintArgs { blocking: true })?,
    };
    out.finish()?;
    Ok(BoardOutput { exit, text: stdout.text() + &stderr.text() })
}

/// PM 에게 온 안 읽은 메시지. 없으면 아무것도 내지 않는다.
fn show_unread_to_pm(ctx: &Ctx, task: &str) -> Result<(), PmError> {
    let records = records_of(ctx)?;
    if let Some(row) = records.named(task, PM_NAME).filter(|row| row.mail_to > row.read_to) {
        show_unread(ctx, row, "")?;
        ctx.out.line("");
    }
    Ok(())
}

/// `pm bootstrap` 처리기.
pub fn run(ctx: &Ctx, args: &BootstrapArgs) -> Result<Exit, PmError> {
    let registered: Vec<String> = registered_repos(&areas_rows(&ctx.home)?).into_iter().collect();
    if let Err(invalid) = validate_task_name(&args.task, &registered, Os::CURRENT) {
        return Ok(name_error(ctx, &invalid.to_string()));
    }
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let request = BootstrapRequest { task: args.task.clone(), json: args.json, force: args.force };
    // 거절이면 보고를 내지 않아 이 함수가 불리지 않는다.
    let reported = Cell::new(false);
    let unread = |ctx: &Ctx, task: &str| {
        reported.set(true);
        show_unread_to_pm(ctx, task)
    };
    let exit = run_bootstrap(ctx, &request, &board_read, &unread, &|| guard.interrupted())?;
    if exit != Exit::Interrupted {
        watch_over(ctx, &args.task)?;
        if reported.get() {
            let kept = keep_delivery(ctx, records_of(ctx)?.named(&args.task, PM_NAME), true)?;
            if kept == Exit::Interrupted {
                return Ok(kept);
            }
            show_next_for_pm(ctx, &args.task)?;
            show_other(ctx, records_of(ctx)?.named(&args.task, PM_NAME))?;
            // 메시지를 받지 못하는 등록은 끝나지 않은 것이다.
            if kept != Exit::Success {
                return Ok(kept);
            }
        }
    }
    Ok(exit)
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_bootstrap.py::test_task_reserved_name_rejected_at_cli`·`test_pm_bootstrap_lease.py::
    //! test_bootstrap_task_invalid_name_rejected_rc1`(바꿔 옮김, 종료 코드 2).
    use crate::cli::{command, parse, PmCommand};
    use pm_core::identity_args::validate_task_name;
    use pm_core::platform::Os;

    fn argv(args: &[&str]) -> Vec<std::ffi::OsString> {
        std::iter::once("pm").chain(args.iter().copied()).map(Into::into).collect()
    }

    /// 인자 셋과 해석 오류(없는 인자·위치 인자·`--task` 빠짐은 2), 줄임 인자와 같은 인자의 마지막 값.
    #[test]
    fn bootstrap_arguments_and_usage_errors() {
        let PmCommand::Bootstrap(args) = parse(argv(&["bootstrap", "--ta", "zz", "--task", "t1", "--js"])).ok().unwrap().command else {
            panic!()
        };
        assert_eq!((args.task.as_str(), args.json, args.force), ("t1", true, false));
        for bad in [&["bootstrap", "--task", "t1", "--with-pytest"][..], &["bootstrap"], &["bootstrap", "--bogus"], &["bootstrap", "--task", "t1", "extra"]] {
            let error = parse(argv(bad)).err().expect("해석 오류");
            assert_eq!(error.exit_code(), 2, "{bad:?}");
        }
    }

    /// 부적합 이름은 해석 오류 글(`error: 부적합 task 명 …`)이 되고 예약 이름(`<등록 저장소>_<N>`)도 거절한다(실행 파일 시험이 종료
    /// 코드 2 를 본다).
    #[test]
    fn task_reserved_name_rejected_at_cli() {
        let registered = vec!["code".to_string()];
        let reserved = validate_task_name("code_1", &registered, Os::CURRENT).unwrap_err().to_string();
        assert!(reserved.starts_with("부적합 task 명 'code_1' — "), "{reserved}");
        assert!(validate_task_name("../evil", &registered, Os::CURRENT).is_err());
        assert!(validate_task_name("feature_1", &registered, Os::CURRENT).is_ok());
        let mut root = command();
        root.build();
        let error = root.find_subcommand_mut("bootstrap").unwrap().error(clap::error::ErrorKind::ValueValidation, reserved);
        assert_eq!(error.exit_code(), 2);
        let rendered = error.render().to_string();
        assert!(rendered.starts_with("error: 부적합 task 명 'code_1'") && rendered.contains("pm bootstrap"), "{rendered}");
    }
}
