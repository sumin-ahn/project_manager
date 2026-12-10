//! 인자 정의와 해석 (Python `cli/board_cmd.build_parser` 의 list·show 와 R2-09 하위 명령 대응, clap).
//!
//! 도움말 글과 clap 오류 글은 Python 판과 맞추지 않는다. 종료 코드는 맞춘다(해석 오류 2, 도움말 0).
//! 값을 받는 인자는 모두 `-` 로 시작하는 수를 값으로 받는다(공통 규칙). `--slot` 은 Python `int()` 처럼 읽는다(`py_int`).

use clap::{Arg, ArgAction, ArgMatches, Command};
use pm_core::design_rules::DESIGN_VALUE_FORMS;
use pm_core::ticket_rules::{DISPOSITION_KINDS, STATUS_DIRS};
use pm_pycompat::pyfmt::{py_int, py_repr_str};
use std::ffi::OsString;
use std::path::PathBuf;

const STATUS_ALL: &str = "all";
const TASK_VALUE_NAME: &str = "이름";
const TICKET_VALUE_NAME: &str = "T-NNNN";
const SLOT_VALUE_NAME: &str = "N";
const USER_VALUE_NAME: &str = "USER";
const TIER_VALUE_NAME: &str = "pm-direct|normal|hard";
/// 처분 종류 위치 인자의 표기(`"|".join(DISPOSITION_KINDS)`, 시험이 같은지 본다).
const DISPOSITION_VALUE_NAME: &str = "merged|dropped";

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

pub struct ClaimArgs {
    pub id: String,
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub task: Option<String>,
    pub user: Option<String>,
}

pub struct CompleteArgs {
    pub id: String,
    pub tests_pass: bool,
    pub allow_missing_log: bool,
    pub allow_untested: bool,
    pub cluster_close: Option<String>,
    pub task: Option<String>,
}

pub struct DiscardArgs {
    pub id: String,
    pub disposition: String,
    pub reason: String,
    pub task: Option<String>,
}

pub struct ReopenArgs {
    pub id: String,
    pub reason: String,
}

pub struct BlockArgs {
    pub id: String,
    pub reason: String,
    pub task: Option<String>,
}

pub struct UnclaimArgs {
    pub id: String,
    pub takeover: bool,
    pub reason: Option<String>,
    pub task: Option<String>,
}

pub struct UnblockArgs {
    pub id: String,
    pub task: Option<String>,
}

pub struct TierArgs {
    pub id: String,
    pub tier: String,
}

pub struct DesignArgs {
    pub id: String,
    pub value: String,
}

pub enum BoardCommand {
    List(ListArgs),
    Show(ShowArgs),
    Claim(ClaimArgs),
    Complete(CompleteArgs),
    Discard(DiscardArgs),
    Reopen(ReopenArgs),
    Block(BlockArgs),
    Unclaim(UnclaimArgs),
    Unblock(UnblockArgs),
    Tier(TierArgs),
    Design(DesignArgs),
    TierSignals(ShowArgs),
}

impl BoardCommand {
    /// Python `_resolved_subcommand` 의 이름(분류 표의 키).
    pub fn name(&self) -> &'static str {
        match self {
            BoardCommand::List(_) => "list",
            BoardCommand::Show(_) => "show",
            BoardCommand::Claim(_) => "claim",
            BoardCommand::Complete(_) => "complete",
            BoardCommand::Discard(_) => "discard",
            BoardCommand::Reopen(_) => "reopen",
            BoardCommand::Block(_) => "block",
            BoardCommand::Unclaim(_) => "unclaim",
            BoardCommand::Unblock(_) => "unblock",
            BoardCommand::Tier(_) => "tier",
            BoardCommand::Design(_) => "design",
            BoardCommand::TierSignals(_) => "tier-signals",
        }
    }
}

/// 해석 결과 — 뿌리의 `--home` 과 board 하위 명령.
pub struct Invocation {
    pub home: Option<PathBuf>,
    pub command: BoardCommand,
}

fn status_values() -> Vec<&'static str> {
    STATUS_DIRS.iter().copied().chain([STATUS_ALL]).collect()
}

/// Python `type=int` — 읽지 못하면 argparse 와 같은 뜻의 값 오류(종료 코드 2).
fn slot_value(text: &str) -> Result<i64, String> {
    py_int(text).ok_or_else(|| format!("invalid int value: {}", py_repr_str(text)))
}

/// 값을 받는 인자 — `-` 로 시작하는 수를 값으로 받는다.
fn value(id: &'static str) -> Arg {
    Arg::new(id).allow_negative_numbers(true)
}

fn ticket_id() -> Arg {
    value("id").value_name(TICKET_VALUE_NAME).required(true)
}

/// `add_task_arg` — 정체성 `--task`.
fn task() -> Arg {
    value("task").long("task").value_name(TASK_VALUE_NAME)
}

fn flag(id: &'static str, long: &'static str) -> Arg {
    Arg::new(id).long(long).action(ArgAction::SetTrue)
}

fn reason(required: bool) -> Arg {
    value("reason").long("reason").required(required)
}

fn board_subcommands() -> Vec<Command> {
    let list = Command::new("list")
        .arg(value("status").long("status").value_parser(status_values()))
        .arg(value("tag").long("tag").value_name("TAG"))
        .arg(flag("mine", "mine"))
        .arg(flag("all", "all"))
        .arg(task());
    let show = Command::new("show").arg(ticket_id());
    // `add_identity_args` — `--repo`·`--slot`·`--task`(폴더를 고르는 실행 명령).
    let claim = Command::new("claim")
        .arg(ticket_id())
        .arg(value("repo").long("repo").value_name(TASK_VALUE_NAME))
        .arg(value("slot").long("slot").value_name(SLOT_VALUE_NAME).value_parser(slot_value))
        .arg(task())
        .arg(value("user").long("user").value_name(USER_VALUE_NAME));
    let complete = Command::new("complete")
        .arg(ticket_id())
        .arg(flag("tests_pass", "tests-pass"))
        .arg(flag("allow_missing_log", "allow-missing-log"))
        .arg(flag("allow_untested", "allow-untested"))
        // 묶음 종결이 붙이는 연결 확인 — 도움말에서 감춘다(Python `help=argparse.SUPPRESS`).
        .arg(value("cluster_close").long("cluster-close").hide(true))
        .arg(task());
    let discard = Command::new("discard")
        .arg(ticket_id())
        .arg(value("disposition").value_name(DISPOSITION_VALUE_NAME).required(true).value_parser(DISPOSITION_KINDS))
        .arg(reason(true))
        .arg(task());
    let reopen = Command::new("reopen").arg(ticket_id()).arg(reason(true));
    let block = Command::new("block").arg(ticket_id()).arg(reason(true)).arg(task());
    let unclaim = Command::new("unclaim").arg(ticket_id()).arg(flag("takeover", "takeover")).arg(reason(false)).arg(task());
    let unblock = Command::new("unblock").arg(ticket_id()).arg(task());
    // tier·design 의 값은 자유 글이다 — 허용값 밖은 명령이 종료 코드 1 로 거절한다.
    let tier = Command::new("tier").arg(ticket_id()).arg(value("tier").value_name(TIER_VALUE_NAME).required(true));
    let design = Command::new("design").arg(ticket_id()).arg(value("value").value_name(DESIGN_VALUE_FORMS).required(true));
    let tier_signals = Command::new("tier-signals").arg(ticket_id());
    vec![list, show, claim, complete, discard, reopen, block, unclaim, unblock, tier, design, tier_signals]
}

/// `pm [--home <경로>] board <하위 명령>`. `--home` 은 뿌리에만 둔다(하위 명령 안에 두면 `--h` 가 `--help` 와 모호하다).
pub fn command() -> Command {
    let board = Command::new("board").disable_help_subcommand(true).subcommand_required(true).subcommands(board_subcommands());
    Command::new("pm")
        .bin_name("pm")
        .infer_long_args(true)
        .args_override_self(true)
        .disable_help_subcommand(true)
        .subcommand_required(true)
        .arg(value("home").long("home").value_name("경로").value_parser(clap::value_parser!(PathBuf)))
        .subcommand(board)
}

/// `argv`(실행 파일 이름 포함)를 해석한다. 해석 오류·도움말은 clap 오류로 돌려준다.
pub fn parse(argv: impl IntoIterator<Item = OsString>) -> Result<Invocation, clap::Error> {
    let matches = command().try_get_matches_from(argv)?;
    let home = matches.get_one::<PathBuf>("home").cloned();
    let (_, board) = matches.subcommand().expect("board 는 필수 하위 명령");
    let (name, m) = board.subcommand().expect("board 의 하위 명령은 필수");
    let id = || required(m, "id");
    let command = match name {
        "list" => BoardCommand::List(ListArgs {
            status: text(m, "status"),
            tag: text(m, "tag"),
            mine: m.get_flag("mine"),
            all: m.get_flag("all"),
            task: text(m, "task"),
        }),
        "show" => BoardCommand::Show(ShowArgs { id: id() }),
        "claim" => BoardCommand::Claim(ClaimArgs {
            id: id(),
            repo: text(m, "repo"),
            slot: m.get_one::<i64>("slot").copied(),
            task: text(m, "task"),
            user: text(m, "user"),
        }),
        "complete" => BoardCommand::Complete(CompleteArgs {
            id: id(),
            tests_pass: m.get_flag("tests_pass"),
            allow_missing_log: m.get_flag("allow_missing_log"),
            allow_untested: m.get_flag("allow_untested"),
            cluster_close: text(m, "cluster_close"),
            task: text(m, "task"),
        }),
        "discard" => BoardCommand::Discard(DiscardArgs {
            id: id(),
            disposition: required(m, "disposition"),
            reason: required(m, "reason"),
            task: text(m, "task"),
        }),
        "reopen" => BoardCommand::Reopen(ReopenArgs { id: id(), reason: required(m, "reason") }),
        "block" => BoardCommand::Block(BlockArgs { id: id(), reason: required(m, "reason"), task: text(m, "task") }),
        "unclaim" => BoardCommand::Unclaim(UnclaimArgs {
            id: id(),
            takeover: m.get_flag("takeover"),
            reason: text(m, "reason"),
            task: text(m, "task"),
        }),
        "unblock" => BoardCommand::Unblock(UnblockArgs { id: id(), task: text(m, "task") }),
        "tier" => BoardCommand::Tier(TierArgs { id: id(), tier: required(m, "tier") }),
        "design" => BoardCommand::Design(DesignArgs { id: id(), value: required(m, "value") }),
        "tier-signals" => BoardCommand::TierSignals(ShowArgs { id: id() }),
        other => unreachable!("정의하지 않은 하위 명령: {other}"),
    };
    Ok(Invocation { home, command })
}

fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

/// clap 이 필수로 확인한 인자.
fn required(matches: &ArgMatches, id: &str) -> String {
    text(matches, id).expect("clap 이 확인한 필수 인자")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<OsString> {
        std::iter::once("pm").chain(args.iter().copied()).map(OsString::from).collect()
    }

    fn board(args: &[&str]) -> BoardCommand {
        let mut full = vec!["board"];
        full.extend(args);
        parse(argv(&full)).unwrap_or_else(|e| panic!("{args:?}: {e}")).command
    }

    fn list(args: &[&str]) -> ListArgs {
        let mut full = vec!["list"];
        full.extend(args);
        match board(&full) {
            BoardCommand::List(list) => list,
            _ => panic!("list 가 아니다"),
        }
    }

    fn claim(args: &[&str]) -> ClaimArgs {
        let mut full = vec!["claim", "T-0001"];
        full.extend(args);
        match board(&full) {
            BoardCommand::Claim(claim) => claim,
            _ => panic!("claim 이 아니다"),
        }
    }

    fn error_code(args: &[&str]) -> i32 {
        parse(argv(args)).err().expect("해석 오류여야 한다").exit_code()
    }

    fn subcommand(name: &str) -> Command {
        command().find_subcommand("board").unwrap().find_subcommand(name).unwrap().clone()
    }

    fn longs(name: &str) -> Vec<String> {
        let mut longs: Vec<String> =
            subcommand(name).get_arguments().filter_map(|arg| arg.get_long().map(str::to_string)).collect();
        longs.sort_unstable();
        longs
    }

    fn positionals(name: &str) -> Vec<String> {
        subcommand(name).get_positionals().map(|arg| arg.get_value_names().unwrap()[0].to_string()).collect()
    }

    #[test]
    fn options_match_the_python_parser() {
        let status = subcommand("list").get_arguments().find(|arg| arg.get_id() == "status").unwrap().clone();
        let values: Vec<String> = status.get_possible_values().iter().map(|v| v.get_name().to_string()).collect();
        assert_eq!(values, ["open", "claimed", "blocked", "done", "discarded", "all"]);
        let table: [(&str, &[&str], &[&str]); 12] = [
            ("list", &["all", "mine", "status", "tag", "task"], &[]),
            ("show", &[], &["T-NNNN"]),
            ("claim", &["repo", "slot", "task", "user"], &["T-NNNN"]),
            ("complete", &["allow-missing-log", "allow-untested", "cluster-close", "task", "tests-pass"], &["T-NNNN"]),
            ("discard", &["reason", "task"], &["T-NNNN", "merged|dropped"]),
            ("reopen", &["reason"], &["T-NNNN"]),
            ("block", &["reason", "task"], &["T-NNNN"]),
            ("unclaim", &["reason", "takeover", "task"], &["T-NNNN"]),
            ("unblock", &["task"], &["T-NNNN"]),
            ("tier", &[], &["T-NNNN", "pm-direct|normal|hard"]),
            ("design", &[], &["T-NNNN", "required | done | n/a"]),
            ("tier-signals", &[], &["T-NNNN"]),
        ];
        assert_eq!(DISPOSITION_VALUE_NAME, DISPOSITION_KINDS.join("|"));
        for (name, options, positional) in table {
            assert_eq!(longs(name), options, "{name}");
            assert_eq!(positionals(name), positional, "{name}");
        }
        let mut names: Vec<String> =
            command().find_subcommand("board").unwrap().get_subcommands().map(|c| c.get_name().to_string()).collect();
        names.sort_unstable();
        let mut expected: Vec<&str> = table.iter().map(|(name, _, _)| *name).collect();
        expected.sort_unstable();
        assert_eq!(names, expected);
        // 위치 인자 표기 `T-NNNN` 은 티켓을 받는 모든 하위 명령이 같다(`test_board_list_scope` 의 표기 시험을 넓힘).
        for (name, _, positional) in table.iter().filter(|(name, _, _)| *name != "list") {
            assert_eq!(positional[0], "T-NNNN", "{name}");
        }
    }

    #[test]
    fn values_like_argparse() {
        let parsed = list(&["--sta", "done", "--status", "open", "--mine", "--mine", "--tag", "-1", "--task=t1"]);
        assert_eq!(parsed.status.as_deref(), Some("open"));
        assert!(parsed.mine && !parsed.all);
        assert_eq!((parsed.tag.as_deref(), parsed.task.as_deref()), (Some("-1"), Some("t1")));
        assert_eq!(list(&["--tag="]).tag.as_deref(), Some(""));
        match board(&["show", "--", "T-0001"]) {
            BoardCommand::Show(show) => assert_eq!(show.id, "T-0001"),
            _ => panic!("show 가 아니다"),
        }
        let invocation = parse(argv(&["--home", "x", "board", "list"])).unwrap();
        assert_eq!(invocation.home, Some(PathBuf::from("x")));
    }

    /// 설계 "인자 해석" 절의 Python 실측 값 — 앞부분 일치, 반복은 마지막 값, 빈 값.
    #[test]
    fn r209_values_match_python_measurements() {
        let parsed = claim(&["--t", "t1", "--u", "me", "--re", "code", "--s", "2"]);
        assert_eq!(
            (parsed.task.as_deref(), parsed.user.as_deref(), parsed.repo.as_deref(), parsed.slot),
            (Some("t1"), Some("me"), Some("code"), Some(2))
        );
        assert_eq!(claim(&["--task", "a", "--task", "b"]).task.as_deref(), Some("b"));
        match board(&["complete", "T-0001", "--te", "--cl", "C-x", "--allow-m"]) {
            BoardCommand::Complete(c) => {
                assert!(c.tests_pass && c.allow_missing_log && !c.allow_untested);
                assert_eq!(c.cluster_close.as_deref(), Some("C-x"));
            }
            _ => panic!(),
        }
        match board(&["complete", "T-0001", "--c", "C-y", "--cluster-close="]) {
            BoardCommand::Complete(c) => assert_eq!(c.cluster_close.as_deref(), Some("")),
            _ => panic!(),
        }
        match board(&["discard", "T-0001", "merged", "--r", "x", "--reason", "y", "--ta", "t1"]) {
            BoardCommand::Discard(d) => {
                assert_eq!((d.disposition.as_str(), d.reason.as_str(), d.task.as_deref()), ("merged", "y", Some("t1")))
            }
            _ => panic!(),
        }
        match board(&["discard", "T-0001", "dropped", "--reason=-막힘 사유"]) {
            BoardCommand::Discard(d) => assert_eq!(d.reason, "-막힘 사유"),
            _ => panic!(),
        }
        match board(&["unclaim", "T-0001", "--tak", "--reason="]) {
            BoardCommand::Unclaim(u) => assert!(u.takeover && u.reason.as_deref() == Some("") && u.task.is_none()),
            _ => panic!(),
        }
        match board(&["block", "T-0001", "--reason", "  공백  "]) {
            BoardCommand::Block(b) => assert_eq!(b.reason, "  공백  "),
            _ => panic!(),
        }
        match board(&["tier", "T-0001", "bogus"]) {
            BoardCommand::Tier(t) => assert_eq!(t.tier, "bogus"),
            _ => panic!(),
        }
        match board(&["design", "T-0001", "DONE"]) {
            BoardCommand::Design(d) => assert_eq!(d.value, "DONE"),
            _ => panic!(),
        }
        assert!(matches!(board(&["tier-signals", "T-0001"]), BoardCommand::TierSignals(s) if s.id == "T-0001"));
    }

    /// `test_identity_args.py::test_add_identity_args_registers_repo_and_slot`.
    #[test]
    fn add_identity_args_registers_repo_and_slot() {
        let parsed = claim(&["--repo", "A", "--slot", "2"]);
        assert_eq!((parsed.repo.as_deref(), parsed.slot), (Some("A"), Some(2)));
    }

    /// `test_add_identity_args_defaults_none_when_omitted`.
    #[test]
    fn add_identity_args_defaults_none_when_omitted() {
        let parsed = claim(&[]);
        assert_eq!((parsed.repo, parsed.slot, parsed.task), (None, None, None));
    }

    /// `test_add_identity_args_registers_task`.
    #[test]
    fn add_identity_args_registers_task() {
        let parsed = claim(&["--task", "payments-refactor"]);
        assert_eq!((parsed.task.as_deref(), parsed.repo, parsed.slot), (Some("payments-refactor"), None, None));
        let both = claim(&["--task", "job1", "--repo", "A", "--slot", "2"]);
        assert_eq!((both.task.as_deref(), both.repo.as_deref(), both.slot), (Some("job1"), Some("A"), Some(2)));
    }

    /// `--slot` 은 Python `int()` 처럼 읽는다(앞뒤 공백, `+` 부호, `_` 구분, 음수). `str::parse` 로는 셋이 실패한다.
    #[test]
    fn slot_is_read_like_python_int() {
        for (text, want) in [(" 7 ", 7), ("+5", 5), ("1_0", 10), ("-1", -1), ("0", 0), ("12", 12)] {
            assert_eq!(claim(&["--slot", text]).slot, Some(want), "{text:?}");
        }
        for text in ["x", "0x1", "1.0", "", "1__0", "_1", "-1e3", "７", "١", "99999999999999999999"] {
            assert_eq!(error_code(&["board", "claim", "T-0001", "--slot", text]), 2, "{text:?}");
        }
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
            &["board", "claim"],
            &["board", "claim", "T-0001", "T-0002"],
            &["board", "claim", "T-0001", "--home", "x"],
            &["board", "complete", "T-0001", "--allow"],
            &["board", "complete", "T-0001", "--t", "x"],
            &["board", "complete", "T-0001", "--tests-pass=1"],
            &["board", "complete", "T-0001", "--cluster-close"],
            &["board", "discard", "T-0001", "bogus", "--reason", "x"],
            &["board", "discard", "T-0001", "merged"],
            &["board", "discard", "T-0001", "--reason", "x"],
            &["board", "discard", "T-0001", "mer", "--reason", "x"],
            &["board", "discard", "T-0001", "MERGED", "--reason", "x"],
            &["board", "discard", "T-0001", "merged", "--reason", "-막힘 사유"],
            &["board", "reopen", "T-0001"],
            &["board", "reopen", "T-0001", "--task", "t1", "--reason", "x"],
            &["board", "reopen", "T-0001", "--t", "t1", "--reason", "x"],
            &["board", "block", "T-0001"],
            &["board", "unclaim", "T-0001", "--ta", "t1"],
            &["board", "unclaim", "T-0001", "--takeover=yes"],
            &["board", "unblock", "T-0001", "--reason", "x"],
            &["board", "tier", "T-0001"],
            &["board", "tier", "T-0001", "hard", "x"],
            &["board", "design", "T-0001"],
            &["board", "tier-signals"],
            &["board", "tier-signals", "T-0001", "--task", "t1"],
            &["board", "cla", "T-0001"],
        ] {
            assert_eq!(error_code(args), 2, "{args:?}");
        }
        for args in [&["board", "list", "-h"][..], &["board", "list", "--h"], &["board", "claim", "--h"], &["board", "complete", "-h"]] {
            assert_eq!(error_code(args), 0, "{args:?}");
        }
    }

    /// 감춘 `--cluster-close` 는 도움말에 없다.
    /// `test_board_list_scope.py::test_ticket_id_arg_uses_t_nnnn_metavar` — 티켓을 받는 하위 명령의 사용법 줄은 `T-NNNN` 표기이고
    /// 맨 `id` 표기가 남지 않는다.
    #[test]
    fn ticket_id_arg_uses_t_nnnn_metavar() {
        let board = command().find_subcommand("board").unwrap().clone();
        let mut checked = 0;
        for mut sub in board.get_subcommands().cloned() {
            if sub.get_positionals().all(|arg| arg.get_id() != "id") {
                continue;
            }
            let usage = sub.render_usage().to_string();
            assert!(usage.contains("T-NNNN"), "{}: {usage}", sub.get_name());
            assert!(!usage.contains(" id") && !usage.contains("<id>"), "{}: {usage}", sub.get_name());
            checked += 1;
        }
        assert_eq!(checked, 11, "티켓을 받는 하위 명령 수(list 를 뺀 11)");
    }

    #[test]
    fn hidden_cluster_close_is_not_in_help() {
        let error = parse(argv(&["board", "complete", "T-0001", "--help"])).err().unwrap();
        let help = error.render().to_string();
        assert!(help.starts_with("Usage: pm board complete [OPTIONS] <T-NNNN>"), "{help}");
        assert!(help.contains("--tests-pass") && !help.contains("cluster-close"), "{help}");
    }
}
