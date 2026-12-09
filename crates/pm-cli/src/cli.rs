//! 인자 정의와 해석 (Python `cli/board_cmd.build_parser` 의 list·show 대응, clap).
//!
//! 도움말 글과 clap 오류 글은 Python 판과 맞추지 않는다. 종료 코드는 맞춘다(해석 오류 2, 도움말 0).

use clap::{Arg, ArgAction, ArgMatches, Command};
use pm_core::ticket_rules::STATUS_DIRS;
use std::ffi::OsString;
use std::path::PathBuf;

const STATUS_ALL: &str = "all";
const TASK_VALUE_NAME: &str = "이름";
const TICKET_VALUE_NAME: &str = "T-NNNN";

pub struct ListArgs {
    pub status: Option<String>,
    pub tag: Option<String>,
    pub mine: bool,
    pub all: bool,
    pub task: Option<String>,
}

pub struct ShowArgs {
    pub id: String,
}

pub enum BoardCommand {
    List(ListArgs),
    Show(ShowArgs),
}

/// 해석 결과 — 뿌리의 `--home` 과 board 하위 명령.
pub struct Invocation {
    pub home: Option<PathBuf>,
    pub command: BoardCommand,
}

fn status_values() -> Vec<&'static str> {
    STATUS_DIRS.iter().copied().chain([STATUS_ALL]).collect()
}

/// `pm [--home <경로>] board {list,show}`. `--home` 은 뿌리에만 둔다(하위 명령 안에 두면 `--h` 가 `--help` 와 모호하다).
pub fn command() -> Command {
    let list = Command::new("list")
        .arg(Arg::new("status").long("status").value_parser(status_values()).allow_negative_numbers(true))
        .arg(Arg::new("tag").long("tag").value_name("TAG").allow_negative_numbers(true))
        .arg(Arg::new("mine").long("mine").action(ArgAction::SetTrue))
        .arg(Arg::new("all").long("all").action(ArgAction::SetTrue))
        .arg(Arg::new("task").long("task").value_name(TASK_VALUE_NAME).allow_negative_numbers(true));
    let show = Command::new("show")
        .arg(Arg::new("id").value_name(TICKET_VALUE_NAME).required(true).allow_negative_numbers(true));
    let board =
        Command::new("board").disable_help_subcommand(true).subcommand_required(true).subcommand(list).subcommand(show);
    Command::new("pm")
        .bin_name("pm")
        .infer_long_args(true)
        .args_override_self(true)
        .disable_help_subcommand(true)
        .subcommand_required(true)
        .arg(
            Arg::new("home")
                .long("home")
                .value_name("경로")
                .value_parser(clap::value_parser!(PathBuf))
                .allow_negative_numbers(true),
        )
        .subcommand(board)
}

/// `argv`(실행 파일 이름 포함)를 해석한다. 해석 오류·도움말은 clap 오류로 돌려준다.
pub fn parse(argv: impl IntoIterator<Item = OsString>) -> Result<Invocation, clap::Error> {
    let matches = command().try_get_matches_from(argv)?;
    let home = matches.get_one::<PathBuf>("home").cloned();
    let (_, board) = matches.subcommand().expect("board 는 필수 하위 명령");
    let command = match board.subcommand().expect("list·show 는 필수 하위 명령") {
        ("list", list) => BoardCommand::List(ListArgs {
            status: text(list, "status"),
            tag: text(list, "tag"),
            mine: list.get_flag("mine"),
            all: list.get_flag("all"),
            task: text(list, "task"),
        }),
        ("show", show) => BoardCommand::Show(ShowArgs { id: text(show, "id").expect("필수 인자") }),
        (other, _) => unreachable!("정의하지 않은 하위 명령: {other}"),
    };
    Ok(Invocation { home, command })
}

fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<OsString> {
        std::iter::once("pm").chain(args.iter().copied()).map(OsString::from).collect()
    }

    fn list(args: &[&str]) -> ListArgs {
        let mut full = vec!["board", "list"];
        full.extend(args);
        match parse(argv(&full)).unwrap().command {
            BoardCommand::List(list) => list,
            BoardCommand::Show(_) => panic!("list 가 아니다"),
        }
    }

    fn error_code(args: &[&str]) -> i32 {
        parse(argv(args)).err().expect("해석 오류여야 한다").exit_code()
    }

    #[test]
    fn options_match_the_python_parser() {
        let board = command().find_subcommand("board").unwrap().clone();
        let list = board.find_subcommand("list").unwrap();
        let mut longs: Vec<&str> = list.get_arguments().filter_map(|arg| arg.get_long()).collect();
        longs.sort_unstable();
        assert_eq!(longs, ["all", "mine", "status", "tag", "task"]);
        let status = list.get_arguments().find(|arg| arg.get_id() == "status").unwrap();
        let values: Vec<String> = status.get_possible_values().iter().map(|v| v.get_name().to_string()).collect();
        assert_eq!(values, ["open", "claimed", "blocked", "done", "discarded", "all"]);
        let show = board.find_subcommand("show").unwrap();
        let positional: Vec<String> =
            show.get_positionals().map(|arg| arg.get_value_names().unwrap()[0].to_string()).collect();
        assert_eq!(positional, ["T-NNNN"]);
        let mut subcommands: Vec<&str> = board.get_subcommands().map(Command::get_name).collect();
        subcommands.sort_unstable();
        assert_eq!(subcommands, ["list", "show"]);
    }

    #[test]
    fn values_like_argparse() {
        let parsed = list(&["--sta", "done", "--status", "open", "--mine", "--mine", "--tag", "-1", "--task=t1"]);
        assert_eq!(parsed.status.as_deref(), Some("open"));
        assert!(parsed.mine && !parsed.all);
        assert_eq!((parsed.tag.as_deref(), parsed.task.as_deref()), (Some("-1"), Some("t1")));
        assert_eq!(list(&["--tag="]).tag.as_deref(), Some(""));
        match parse(argv(&["board", "show", "--", "T-0001"])).unwrap().command {
            BoardCommand::Show(show) => assert_eq!(show.id, "T-0001"),
            BoardCommand::List(_) => panic!("show 가 아니다"),
        }
        let invocation = parse(argv(&["--home", "x", "board", "list"])).unwrap();
        assert_eq!(invocation.home, Some(PathBuf::from("x")));
    }

    #[test]
    fn parse_errors_are_2_and_help_is_0() {
        for args in [
            &["board", "list", "--bogus"][..],
            &["board", "list", "--status", "nope"],
            &["board", "list", "--status"],
            &["board", "list", "--t", "x"],
            &["board", "list", "--all=1"],
            &["board", "show"],
            &["board", "show", "T-0001", "T-0002"],
            &["board", "bogus"],
            &["board", "help"],
            &["board"],
            &[],
            &["board", "list", "--home", "x"],
        ] {
            assert_eq!(error_code(args), 2, "{args:?}");
        }
        assert_eq!(error_code(&["board", "list", "-h"]), 0);
        assert_eq!(error_code(&["board", "list", "--h"]), 0);
    }
}
