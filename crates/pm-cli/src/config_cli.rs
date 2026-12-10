//! `pm config`·`pm worktree` 인자 정의와 해석 (Python `cli/config_cmd.build_parser` 의 R3-05 하위 명령 아홉과 `cli/worktree_cmd.main`
//! 의 파서, clap).
//!
//! 도움말 글과 clap 오류 글은 Python 판과 맞추지 않는다. 종료 코드는 맞춘다(해석 오류 2, 도움말 0). 하위 명령이 빠진 `pm config` 는
//! 도움말과 1, 하위 동작이 빠진 그룹(`repo`·`worktree`)은 그룹 도움말과 0 이다(Python 실측). 둘 다 홈을 찾기 전에 끝난다.
//! 브랜치 이름을 받는 값(`--onto`, `--base`, `switch`·`dev` 의 브랜치)은 `-` 로 시작하면 해석 오류다(옵션 꼴 값, Python 은 받는다).

use crate::cli::{flag, slot_value, value, PmCommand};
use clap::{Arg, ArgAction, ArgMatches, Command};
use pm_core::exit::Exit;

/// Python `repo_protection._FACADE_PROG` — 안내 글의 명령 표기(9단계 교체에서 바꾼다).
pub const FACADE_PROG: &str = "pm-config";
/// 브랜치 값이 옵션 꼴일 때의 해석 오류 글.
const OPTION_LIKE_BRANCH: &str = "브랜치 값은 `-` 로 시작할 수 없다(옵션 꼴 값 거절)";
const NAME_VALUE: &str = "이름";
const TASK_VALUE: &str = "<task>";

pub struct RepoAddArgs {
    pub name: String,
    pub git: Option<String>,
    pub owner: Option<String>,
    pub user: Option<String>,
    pub base: Option<String>,
    pub protected: Option<String>,
}

pub struct WorktreeAddArgs {
    pub repo: String,
    pub readonly: bool,
    pub task: Option<String>,
    pub user_ack: Option<String>,
    pub folders: Option<String>,
}

pub enum ConfigCommand {
    RepoAdd(RepoAddArgs),
    RepoProtected { name: String, value: Option<String> },
    RepoList,
    WorktreeAdd(WorktreeAddArgs),
    WorktreePruneStale,
    WorktreeRemove { slot: String, user_ack: Vec<String>, force: bool },
    Verify { target: String, value: Option<String> },
    Alloc { repo: String, task: String, folders: Option<String> },
    Release { slot: String, task: Option<String>, force: bool },
}

/// `add_identity_args` — `--repo`·`--slot`·`--task`.
pub struct IdentityArgs {
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub task: Option<String>,
}

pub enum WorktreeCommand {
    Dev { submodule: String, branch: String, identity: IdentityArgs },
    Sync(IdentityArgs),
    Status { slot: Option<String>, task: Option<String> },
    Rebase { slot: Option<String>, task: Option<String>, onto: Option<String> },
    Refresh { slot: String, onto: Option<String> },
    Record { slot: String },
    Switch { slot: String, branch: String },
}

/// 브랜치 이름을 받는 값 — `-` 로 시작하면 거절(git 이 옵션으로 읽을 수 있는 값, R3-04 리뷰가 넘긴 것).
fn branch_value(text: &str) -> Result<String, String> {
    if text.starts_with('-') {
        return Err(OPTION_LIKE_BRANCH.to_string());
    }
    Ok(text.to_string())
}

fn opt(id: &'static str, long: &'static str, value_name: &'static str) -> Arg {
    value(id).long(long).value_name(value_name)
}

fn required(id: &'static str) -> Arg {
    value(id).required(true)
}

fn group(name: &'static str, subcommands: Vec<Command>) -> Command {
    Command::new(name).disable_help_subcommand(true).subcommands(subcommands)
}

/// `pm config` 트리(R3-05 하위 명령 아홉).
pub fn config_command() -> Command {
    let repo_add = Command::new("add")
        .arg(required("name"))
        .arg(opt("git", "git", "URL"))
        .arg(opt("owner", "owner", NAME_VALUE))
        .arg(opt("user", "user", NAME_VALUE))
        .arg(opt("base", "base", "BRANCH").value_parser(branch_value))
        .arg(opt("protected", "protected", "\"main,develop\""));
    let repo_protected = Command::new("protected").arg(required("name")).arg(value("value"));
    let repo = group("repo", vec![repo_add, repo_protected, Command::new("list")]);
    let worktree_add = Command::new("add")
        .arg(required("repo"))
        .arg(flag("readonly", "readonly"))
        .arg(opt("task", "task", TASK_VALUE))
        .arg(opt("user_ack", "user-ack", "<repo>"))
        .arg(opt("folders", "folders", "<폴더,…>"));
    let worktree_remove = Command::new("remove")
        .arg(required("slot"))
        .arg(opt("user_ack", "user-ack", "<값>").action(ArgAction::Append))
        .arg(flag("force", "force"));
    let worktree = group("worktree", vec![worktree_add, Command::new("prune-stale"), worktree_remove]);
    let verify = Command::new("verify").arg(required("target")).arg(value("value"));
    let alloc =
        Command::new("alloc").arg(required("repo")).arg(opt("task", "task", TASK_VALUE).required(true)).arg(opt("folders", "folders", "<폴더,…>"));
    let release = Command::new("release").arg(required("slot")).arg(opt("task", "task", TASK_VALUE)).arg(flag("force", "force"));
    group("config", vec![repo, worktree, verify, alloc, release])
}

/// `pm worktree` 트리(하위 명령 일곱, 하위 명령 필수).
pub fn worktree_command() -> Command {
    let identity = |command: Command| {
        command
            .arg(opt("repo", "repo", NAME_VALUE))
            .arg(opt("slot", "slot", "N").value_parser(slot_value))
            .arg(opt("task", "task", NAME_VALUE))
    };
    let dev = identity(Command::new("dev").arg(required("submodule")).arg(required("branch").value_parser(branch_value)));
    let sync = identity(Command::new("sync"));
    let status = Command::new("status").arg(value("slot")).arg(opt("task", "task", "TASK"));
    let onto = || opt("onto", "onto", "ONTO").value_parser(branch_value);
    let rebase = Command::new("rebase").arg(value("slot")).arg(opt("task", "task", "TASK")).arg(onto());
    let refresh = Command::new("refresh").arg(required("slot")).arg(onto());
    let record = Command::new("record").arg(required("slot"));
    let switch = Command::new("switch").arg(required("slot")).arg(required("branch").value_parser(branch_value));
    group("worktree", vec![dev, sync, status, rebase, refresh, record, switch]).subcommand_required(true)
}

fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

fn must(matches: &ArgMatches, id: &str) -> String {
    text(matches, id).expect("clap 이 확인한 필수 인자")
}

/// 뿌리에서 `path` 를 따라간 명령의 도움말 글(사용법 줄의 이름이 `pm config …` 가 되도록 뿌리를 만든 뒤 찾는다).
fn help_text(path: &[&str]) -> String {
    let mut root = crate::cli::command();
    root.build();
    let mut current = &mut root;
    for name in path {
        current = current.find_subcommand_mut(name).expect("등록한 하위 명령");
    }
    current.render_help().to_string()
}

/// `pm config …` 해석. 하위 명령이 빠지면 도움말과 1, 그룹의 하위 동작이 빠지면 그룹 도움말과 0.
pub fn parse_config(matches: &ArgMatches) -> PmCommand {
    let Some((name, m)) = matches.subcommand() else {
        return PmCommand::Help { text: help_text(&["config"]), exit: Exit::Rejected };
    };
    let command = match name {
        "repo" => {
            let Some((action, m)) = m.subcommand() else {
                return PmCommand::Help { text: help_text(&["config", "repo"]), exit: Exit::Success };
            };
            match action {
                "add" => ConfigCommand::RepoAdd(RepoAddArgs {
                    name: must(m, "name"),
                    git: text(m, "git"),
                    owner: text(m, "owner"),
                    user: text(m, "user"),
                    base: text(m, "base"),
                    protected: text(m, "protected"),
                }),
                "protected" => ConfigCommand::RepoProtected { name: must(m, "name"), value: text(m, "value") },
                "list" => ConfigCommand::RepoList,
                other => unreachable!("정의하지 않은 repo 하위 명령: {other}"),
            }
        }
        "worktree" => {
            let Some((action, m)) = m.subcommand() else {
                return PmCommand::Help { text: help_text(&["config", "worktree"]), exit: Exit::Success };
            };
            match action {
                "add" => ConfigCommand::WorktreeAdd(WorktreeAddArgs {
                    repo: must(m, "repo"),
                    readonly: m.get_flag("readonly"),
                    task: text(m, "task"),
                    user_ack: text(m, "user_ack"),
                    folders: text(m, "folders"),
                }),
                "prune-stale" => ConfigCommand::WorktreePruneStale,
                "remove" => ConfigCommand::WorktreeRemove {
                    slot: must(m, "slot"),
                    user_ack: m.get_many::<String>("user_ack").map(|values| values.cloned().collect()).unwrap_or_default(),
                    force: m.get_flag("force"),
                },
                other => unreachable!("정의하지 않은 worktree 하위 명령: {other}"),
            }
        }
        "verify" => ConfigCommand::Verify { target: must(m, "target"), value: text(m, "value") },
        "alloc" => ConfigCommand::Alloc { repo: must(m, "repo"), task: must(m, "task"), folders: text(m, "folders") },
        "release" => ConfigCommand::Release { slot: must(m, "slot"), task: text(m, "task"), force: m.get_flag("force") },
        other => unreachable!("정의하지 않은 config 하위 명령: {other}"),
    };
    PmCommand::Config(command)
}

fn identity(m: &ArgMatches) -> IdentityArgs {
    IdentityArgs { repo: text(m, "repo"), slot: m.get_one::<i64>("slot").copied(), task: text(m, "task") }
}

/// `pm worktree …` 해석(하위 명령은 clap 이 필수로 확인했다).
pub fn parse_worktree(matches: &ArgMatches) -> PmCommand {
    let (name, m) = matches.subcommand().expect("worktree 의 하위 명령은 필수");
    PmCommand::Worktree(match name {
        "dev" => WorktreeCommand::Dev { submodule: must(m, "submodule"), branch: must(m, "branch"), identity: identity(m) },
        "sync" => WorktreeCommand::Sync(identity(m)),
        "status" => WorktreeCommand::Status { slot: text(m, "slot"), task: text(m, "task") },
        "rebase" => WorktreeCommand::Rebase { slot: text(m, "slot"), task: text(m, "task"), onto: text(m, "onto") },
        "refresh" => WorktreeCommand::Refresh { slot: must(m, "slot"), onto: text(m, "onto") },
        "record" => WorktreeCommand::Record { slot: must(m, "slot") },
        "switch" => WorktreeCommand::Switch { slot: must(m, "slot"), branch: must(m, "branch") },
        other => unreachable!("정의하지 않은 worktree 하위 명령: {other}"),
    })
}

#[cfg(test)]
mod tests {
    //! 인자 사례 150개(`tests/fixtures/config_arg_cases.tsv`, 생성기 `tools/twoway/gen_config_arg_cases.py`)를 Python 결과와 맞대고,
    //! 옮긴 파서 시험(설계 11.4절 `config_cli::tests`)을 본다.
    use super::*;
    use crate::cli::{parse, Invocation};
    use pm_pycompat::pyjson::{loads, JValue};
    use std::ffi::OsString;

    const CASES: &str = include_str!("../tests/fixtures/config_arg_cases.tsv");

    /// Rust 판만 다른 사례와 Rust 결과(설계 5.2절 다섯과 옵션 꼴 브랜치 값 하나). 값이 있으면 그 해석 값, 없으면 해석 오류 2.
    const RUST_ONLY: [(&str, &str, Option<&str>); 6] = [
        ("config", r#"["repo", "add", "code", "--git", "-u v"]"#, None),
        ("config", r#"["verify", "code", "-x y"]"#, None),
        (
            "config",
            r#"["repo", "add", "code", "--git", "u", "--"]"#,
            Some(r#"{"base": null, "command": "repo", "git": "u", "name": "code", "owner": null, "protected": null, "repo_command": "add", "user": null}"#),
        ),
        ("worktree", r#"["dev", "vendor/sub", "devb", "--slot", "７"]"#, None),
        ("worktree", r#"["dev", "vendor/sub", "devb", "--slot", "99999999999999999999"]"#, None),
        ("worktree", r#"["switch", "code_1", "--", "-b"]"#, None),
    ];

    fn argv(tool: &str, args: &[String]) -> Vec<OsString> {
        ["pm", tool].iter().map(OsString::from).chain(args.iter().map(OsString::from)).collect()
    }

    fn s(text: &str) -> JValue {
        JValue::Str(text.to_string())
    }

    fn opt(value: &Option<String>) -> JValue {
        value.as_deref().map_or(JValue::Null, s)
    }

    fn object(pairs: Vec<(&str, JValue)>) -> JValue {
        let mut pairs: Vec<(String, JValue)> = pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        JValue::Obj(pairs)
    }

    /// Rust 해석 값을 Python 칸 이름의 객체로(칸 이름 순).
    fn values(command: &PmCommand) -> JValue {
        match command {
            PmCommand::Config(command) => match command {
                ConfigCommand::RepoAdd(a) => object(vec![
                    ("command", s("repo")),
                    ("repo_command", s("add")),
                    ("name", s(&a.name)),
                    ("git", opt(&a.git)),
                    ("owner", opt(&a.owner)),
                    ("user", opt(&a.user)),
                    ("base", opt(&a.base)),
                    ("protected", opt(&a.protected)),
                ]),
                ConfigCommand::RepoProtected { name, value } => {
                    object(vec![("command", s("repo")), ("repo_command", s("protected")), ("name", s(name)), ("value", opt(value))])
                }
                ConfigCommand::RepoList => object(vec![("command", s("repo")), ("repo_command", s("list"))]),
                ConfigCommand::WorktreeAdd(a) => object(vec![
                    ("command", s("worktree")),
                    ("worktree_command", s("add")),
                    ("repo", s(&a.repo)),
                    ("readonly", JValue::Bool(a.readonly)),
                    ("task", opt(&a.task)),
                    ("user_ack", opt(&a.user_ack)),
                    ("folders", opt(&a.folders)),
                ]),
                ConfigCommand::WorktreePruneStale => object(vec![("command", s("worktree")), ("worktree_command", s("prune-stale"))]),
                ConfigCommand::WorktreeRemove { slot, user_ack, force } => object(vec![
                    ("command", s("worktree")),
                    ("worktree_command", s("remove")),
                    ("slot", s(slot)),
                    ("user_ack", JValue::Arr(user_ack.iter().map(|v| s(v)).collect())),
                    ("force", JValue::Bool(*force)),
                ]),
                ConfigCommand::Verify { target, value } => object(vec![("command", s("verify")), ("target", s(target)), ("value", opt(value))]),
                ConfigCommand::Alloc { repo, task, folders } => {
                    object(vec![("command", s("alloc")), ("repo", s(repo)), ("task", s(task)), ("folders", opt(folders))])
                }
                ConfigCommand::Release { slot, task, force } => {
                    object(vec![("command", s("release")), ("slot", s(slot)), ("task", opt(task)), ("force", JValue::Bool(*force))])
                }
            },
            PmCommand::Worktree(command) => {
                let identity = |name: &str, i: &IdentityArgs, mut extra: Vec<(&'static str, JValue)>| {
                    extra.extend([
                        ("command", s(name)),
                        ("repo", opt(&i.repo)),
                        ("slot", i.slot.map_or(JValue::Null, |n| JValue::Int(i128::from(n)))),
                        ("task", opt(&i.task)),
                    ]);
                    object(extra)
                };
                match command {
                    WorktreeCommand::Dev { submodule, branch, identity: i } => {
                        identity("dev", i, vec![("submodule", s(submodule)), ("branch", s(branch))])
                    }
                    WorktreeCommand::Sync(i) => identity("sync", i, Vec::new()),
                    WorktreeCommand::Status { slot, task } => object(vec![("command", s("status")), ("slot", opt(slot)), ("task", opt(task))]),
                    WorktreeCommand::Rebase { slot, task, onto } => {
                        object(vec![("command", s("rebase")), ("slot", opt(slot)), ("task", opt(task)), ("onto", opt(onto))])
                    }
                    WorktreeCommand::Refresh { slot, onto } => object(vec![("command", s("refresh")), ("slot", s(slot)), ("onto", opt(onto))]),
                    WorktreeCommand::Record { slot } => object(vec![("command", s("record")), ("slot", s(slot))]),
                    WorktreeCommand::Switch { slot, branch } => {
                        object(vec![("command", s("switch")), ("slot", s(slot)), ("branch", s(branch))])
                    }
                }
            }
            PmCommand::Board(_) | PmCommand::Help { .. } => panic!("값이 있는 해석이 아니다"),
        }
    }

    /// Rust 결과: 해석 값이 있으면 ("ok", 값), 도움말이면 (종료 코드, null), 해석 오류면 (종료 코드, null).
    fn outcome(tool: &str, args: &[String]) -> (String, JValue) {
        match parse(argv(tool, args)) {
            Ok(Invocation { command: PmCommand::Help { exit, .. }, .. }) => (exit.code().to_string(), JValue::Null),
            Ok(Invocation { command, .. }) => ("ok".to_string(), values(&command)),
            Err(error) => (error.exit_code().to_string(), JValue::Null),
        }
    }

    fn sorted(value: JValue) -> JValue {
        match value {
            JValue::Obj(mut pairs) => {
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                JValue::Obj(pairs)
            }
            other => other,
        }
    }

    /// 사례 150개: Python 이 해석에 성공하면 같은 값, 도움말·해석 오류면 같은 종료 코드. Rust 판만 다른 사례는 표의 Rust 결과.
    #[test]
    fn argument_cases_match_python() {
        let mut checked = 0;
        let mut rust_only = 0;
        for line in CASES.lines() {
            let cells: Vec<&str> = line.split('\t').collect();
            assert_eq!(cells.len(), 5, "{line}");
            let (tool, args_json, python_rc, python_values) = (cells[1], cells[2], cells[3], cells[4]);
            let args: Vec<String> = match loads(args_json).unwrap() {
                JValue::Arr(items) => items.into_iter().map(|item| match item {
                    JValue::Str(text) => text,
                    other => panic!("{other:?}"),
                }).collect(),
                other => panic!("{other:?}"),
            };
            let (rc, values) = outcome(tool, &args);
            if let Some((_, _, rust)) = RUST_ONLY.iter().find(|(t, a, _)| *t == tool && *a == args_json) {
                rust_only += 1;
                match rust {
                    Some(expected) => assert_eq!((rc.as_str(), values), ("ok", sorted(loads(expected).unwrap())), "{line}"),
                    None => assert_eq!(rc, "2", "{line}"),
                }
            } else {
                assert_eq!(rc, python_rc, "{line}");
                if rc == "ok" {
                    assert_eq!(values, sorted(loads(python_values).unwrap()), "{line}");
                }
            }
            checked += 1;
        }
        assert_eq!((checked, rust_only), (150, RUST_ONLY.len()));
    }

    fn config(args: &[&str]) -> PmCommand {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        parse(argv("config", &args)).unwrap_or_else(|e| panic!("{args:?}: {e}")).command
    }

    /// `test_main_no_args_non_tty_shows_help`(바꿔 옮김: R3-05 하위 명령만 도움말에 있다), `test_main_repo_without_add_shows_group_help`,
    /// `test_main_worktree_without_add_shows_group_help`, `test_dash_help_flag_exits_zero`.
    #[test]
    fn help_without_subcommand_and_group_help() {
        match config(&[]) {
            PmCommand::Help { text, exit } => {
                assert_eq!(exit, Exit::Rejected);
                assert!(text.starts_with("Usage: pm config [COMMAND]"), "{text}");
                for name in ["repo", "worktree", "verify", "alloc", "release"] {
                    assert!(text.contains(&format!("  {name}")), "{name}: {text}");
                }
            }
            _ => panic!("도움말이어야 한다"),
        }
        for (group, actions) in [("repo", ["add", "protected", "list"]), ("worktree", ["add", "prune-stale", "remove"])] {
            match config(&[group]) {
                PmCommand::Help { text, exit } => {
                    assert_eq!(exit, Exit::Success);
                    assert!(text.starts_with(&format!("Usage: pm config {group} [COMMAND]")), "{text}");
                    for action in actions {
                        assert!(text.contains(action), "{action}: {text}");
                    }
                }
                _ => panic!("그룹 도움말이어야 한다"),
            }
        }
        for args in [&["config", "-h"][..], &["config", "--help"], &["config", "repo", "-h"], &["worktree", "-h"]] {
            let argv: Vec<OsString> = std::iter::once("pm").chain(args.iter().copied()).map(OsString::from).collect();
            assert_eq!(parse(argv).err().expect("도움말").exit_code(), 0, "{args:?}");
        }
    }

    /// `test_cli_repo_add_accepts_protected_flag`, `test_cli_repo_list_parses`, `test_cli_repo_protected_get_parses_without_value`,
    /// `test_cli_repo_protected_set_parses_value`, `test_repo_add_parser_base_optional`, `test_repo_add_parser_rejects_test_flag` — `repo add`
    /// 의 값 인자와 앞부분 일치, 되풀이는 뒤 값, 빈 값, 빠진 `--base`, `repo list`·`repo protected` 값 하나와 둘, 없는 `--test`.
    #[test]
    fn repo_add_parser_values() {
        match config(&["repo", "add", "svc", "--g", "u1", "--git", "u2", "--p", "main,rel", "--b", "dev", "--o", "", "--u", "me"]) {
            PmCommand::Config(ConfigCommand::RepoAdd(a)) => {
                assert_eq!(a.name, "svc");
                assert_eq!(
                    (a.git.as_deref(), a.protected.as_deref(), a.base.as_deref(), a.owner.as_deref(), a.user.as_deref()),
                    (Some("u2"), Some("main,rel"), Some("dev"), Some(""), Some("me"))
                );
            }
            _ => panic!("repo add 가 아니다"),
        }
        match config(&["repo", "add", "svc", "--git", "u"]) {
            PmCommand::Config(ConfigCommand::RepoAdd(a)) => assert_eq!((a.base, a.protected), (None, None)),
            _ => panic!("repo add 가 아니다"),
        }
        assert!(matches!(config(&["repo", "list"]), PmCommand::Config(ConfigCommand::RepoList)));
        for (args, want) in [(&["repo", "protected", "svc"][..], None), (&["repo", "protected", "svc", "main,release"], Some("main,release"))] {
            match config(args) {
                PmCommand::Config(ConfigCommand::RepoProtected { name, value }) => assert_eq!((name.as_str(), value.as_deref()), ("svc", want)),
                _ => panic!("repo protected 가 아니다"),
            }
        }
        let argv: Vec<OsString> = ["pm", "config", "repo", "add", "svc", "--git", "u", "--test", "x"].into_iter().map(OsString::from).collect();
        assert_eq!(parse(argv).err().expect("해석 오류").exit_code(), 2);
    }

    /// `test_build_parser_worktree_remove_parses_slot_user_ack_and_force` — `--user-ack` 는 되풀이한 값을 모두 모은다(`worktree add`
    /// 는 뒤 값 하나).
    #[test]
    fn worktree_remove_collects_every_user_ack() {
        match config(&["worktree", "remove", "work/R_1", "--user-ack", "work/R_1", "--user-ack", "feat", "--force"]) {
            PmCommand::Config(ConfigCommand::WorktreeRemove { slot, user_ack, force }) => {
                assert_eq!((slot.as_str(), user_ack, force), ("work/R_1", vec!["work/R_1".to_string(), "feat".to_string()], true));
            }
            _ => panic!("worktree remove 가 아니다"),
        }
        match config(&["worktree", "add", "R", "--user-ack", "a", "--user-ack", "b", "--u", "R"]) {
            PmCommand::Config(ConfigCommand::WorktreeAdd(a)) => assert_eq!(a.user_ack.as_deref(), Some("R")),
            _ => panic!("worktree add 가 아니다"),
        }
    }

    /// `test_worktree_add_parser_rejects_test_flag`, `test_argument_count_is_an_argparse_error`,
    /// `test_pm_config_has_no_explicit_repo_slot_or_session_cli_flags`, `test_main_dev_rejects_legacy_worktree_slot_flag`,
    /// `test_main_sync_rejects_legacy_session_flag` — 없는 인자와 인자 수 어긋남은 해석 오류 2.
    #[test]
    fn unknown_flags_and_counts_are_parse_errors() {
        for args in [
            &["config", "worktree", "add", "R", "--test", "x"][..],
            &["config", "verify", "a", "b", "c"],
            &["config", "alloc", "R", "--task", "t", "--repo", "R"],
            &["config", "alloc", "R", "--task", "t", "--slot", "1"],
            &["config", "release", "work/R_1", "--session", "s"],
            &["worktree", "dev", "vendor/sub", "devb", "--worktree-slot", "1"],
            &["worktree", "sync", "--session", "s"],
        ] {
            let argv: Vec<OsString> = std::iter::once("pm").chain(args.iter().copied()).map(OsString::from).collect();
            assert_eq!(parse(argv).err().expect("해석 오류").exit_code(), 2, "{args:?}");
        }
    }

    /// 브랜치 이름 값이 옵션 꼴이면 해석 오류 2(`--onto=--force` 등, R3-04 리뷰가 넘긴 것). `-` 로 시작하는 다른 값은 그대로 받는다.
    #[test]
    fn option_like_branch_values_are_parse_errors() {
        for args in [
            &["worktree", "rebase", "code_1", "--onto=--force"][..],
            &["worktree", "refresh", "code_4", "--onto=-x"],
            &["worktree", "switch", "code_1", "--", "--force"],
            &["worktree", "dev", "vendor/sub", "--", "-b"],
            &["config", "repo", "add", "code", "--git", "u", "--base=-x"],
        ] {
            let argv: Vec<OsString> = std::iter::once("pm").chain(args.iter().copied()).map(OsString::from).collect();
            let error = parse(argv).err().expect("해석 오류");
            assert_eq!(error.exit_code(), 2, "{args:?}");
            assert!(error.to_string().contains(OPTION_LIKE_BRANCH), "{args:?}: {error}");
        }
        assert!(matches!(config(&["repo", "protected", "code", "--", "-x"]), PmCommand::Config(ConfigCommand::RepoProtected { .. })));
        let args: Vec<String> = ["rebase", "code_1", "--onto=origin/main"].iter().map(|a| a.to_string()).collect();
        assert_eq!(outcome("worktree", &args).0, "ok");
    }

    /// `--slot` 은 `py_int`(공백 둘러싼 값, `+` 부호, `_` 구분).
    #[test]
    fn slot_is_read_like_python_int() {
        for (text, want) in [(" 7 ", 7), ("+2", 2), ("1_0", 10)] {
            let args: Vec<String> = ["dev", "vendor/sub", "devb", "--repo", "R", "--slot", text].iter().map(|a| a.to_string()).collect();
            match parse(argv("worktree", &args)).unwrap().command {
                PmCommand::Worktree(WorktreeCommand::Dev { identity, .. }) => assert_eq!(identity.slot, Some(want), "{text:?}"),
                _ => panic!("dev 가 아니다"),
            }
        }
    }
}
