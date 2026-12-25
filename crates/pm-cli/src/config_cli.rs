//! `pm config`·`pm worktree`·`pm local-conf` 인자 정의와 해석 (Python `cli/config_cmd.build_parser` 의 R3-05 하위 명령 아홉과 R3-06
//! 의 `status`·`whoami`·`task`, `cli/worktree_cmd.main` 의 파서, `cli/local_conf.main` 의 모양 판정, clap).
//!
//! 도움말 글과 clap 오류 글은 Python 판과 맞추지 않는다. 종료 코드는 맞춘다(해석 오류 2, 도움말 0). 하위 명령이 빠진 `pm config` 는
//! 도움말과 1, 하위 동작이 빠진 그룹(`repo`·`worktree`·`task`·`task todo`)은 그룹 도움말과 0 이다(Python 실측). 둘 다 홈을 찾기 전에
//! 끝난다. `status` 의 뒤 단계 인자 가운데 `--with-board` 는 R4-10, `--with-adapters` 는 R6-03 이 등록하고 `--from` 은 등록하지
//! 않는다(R3-06 설계 D2, R6-03 설계 P4). `sync-adapter-config`(R6-03)는 `--list`·`--check`·`--accept <경로>`·`--accept-all` 가운데
//! 하나만 받고(둘 이상은 해석 오류 2) 없으면 `--list` 다. `pm config delegate models --harness <이름> --json`(R4-10)은 묶음 `delegate` 아래에 있고 묶음만 주면 도움말과 0 이다.
//! `pm local-conf` 는 `--keys` 가 필수인 clap 꼴이라 순서 바꿈·되풀이·앞부분을 받는다(Python 은 두 모양만, D12).
//! 브랜치 이름을 받는 값(`--onto`, `--base`, `switch`·`dev` 의 브랜치)은 `-` 로 시작하면 해석 오류다(옵션 꼴 값, Python 은 받는다).

use crate::cli::{flag, init_args, init_command, slot_value, value, InitArgs, PmCommand};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use pm_core::exit::Exit;

/// Python `repo_protection._FACADE_PROG` — 정의는 pm-core `verify_rules` 한 곳이다(R5-04 K4).
pub use pm_core::verify_rules::FACADE_PROG;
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
    Verify { target: String, value: Option<String>, ci: Option<String>, release: Option<String> },
    Alloc { repo: String, task: String, folders: Option<String> },
    Release { slot: String, task: Option<String>, force: bool },
    /// `status [--json] [--with-remote] [--with-board] [--with-adapters]` — 범위 깃발을 `--json` 없이 주면 처리 함수가 종료 코드 2 로 멈춘다.
    Status { json: bool, with_remote: bool, with_board: bool, with_adapters: bool },
    /// `sync-adapter-config [--list | --check | --accept <경로> | --accept-all]`(R6-03).
    SyncAdapterConfig(SyncAdapterArgs),
    /// `delegate models --harness <이름> --json`(R4-10) — 하네스 모델 목록 한 줄. `--json` 은 clap 필수 깃발이다.
    DelegateModels { harness: String },
    Whoami,
    TaskNew { name: String },
    TaskEnd { name: String },
    TaskClose { name: String },
    TaskReopen { name: String, archive: Option<String> },
    TaskPrefix { name: String, value: String, user_ack: Option<String> },
    TaskBranch { name: String, slot: String, branch: String, parent: String },
    TodoAdd { name: String, text: String },
    TodoList { name: String },
    TodoDone { name: String, todo_id: i64 },
    /// `init [<board init 인자>]`(R6-02) — board init 을 같은 프로세스에서 부른 뒤 에이전트 카드를 그린다.
    Init(InitArgs),
    /// `update [--dry-run] [--changes]`(R6-06) — 뿌리 `update` 와 같은 정의·같은 차례.
    Update(pm_infra::engine_update::EngineUpdateOptions),
    /// `add-harness HARNESS [--dry-run]`(R6-05) — 설치된 홈에 하네스 하나를 더한다. 이름 확인은 처리 함수가 한다(Python 글, 1).
    AddHarness { harness: String, dry_run: bool },
    /// `apply [--set 키=값]... [--json]`(R6-05) — local.conf 값을 파생 파일에 반영한다. 같은 키는 뒤 값(첫 자리).
    Apply { sets: Vec<(String, String)>, json: bool },
    /// `upstream show`(R6-07) — local.conf `upstream.path` 와 판 고정의 받는 곳.
    UpstreamShow,
    /// `upstream set <값>`(R6-07) — checkout 경로는 local.conf, 릴리즈 주소는 판 고정 `release=`.
    UpstreamSet { value: String },
}

/// `sync-adapter-config` 의 갈래(하나만 참이거나 `accept` 가 있다. 모두 비면 `--list`).
pub struct SyncAdapterArgs {
    pub list: bool,
    pub check: bool,
    pub accept: Option<String>,
    pub accept_all: bool,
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
    let verify = Command::new("verify").arg(required("target")).arg(value("value")).arg(opt("ci", "ci", "<명령>").conflicts_with("value").help("push 뒤 CI 가 끝나기를 기다리는 명령. 성공이면 0 으로 끝난다. `none` 이면 지운다"))
        .arg(opt("release", "release", "<명령>").conflicts_with_all(["value", "ci"]).help("판을 내는 명령의 앞부분. 뒤에 붙는 것은 `pm release --help` 에 있다. `none` 이면 지운다"));
    let alloc =
        Command::new("alloc").arg(required("repo")).arg(opt("task", "task", TASK_VALUE).required(true)).arg(opt("folders", "folders", "<폴더,…>"));
    let release = Command::new("release").arg(required("slot")).arg(opt("task", "task", TASK_VALUE)).arg(flag("force", "force"));
    let status = Command::new("status")
        .arg(flag("json", "json"))
        .arg(flag("with_remote", "with-remote"))
        .arg(flag("with_board", "with-board"))
        .arg(flag("with_adapters", "with-adapters"));
    let sync_adapter = Command::new("sync-adapter-config")
        .arg(flag("list", "list"))
        .arg(flag("check", "check"))
        .arg(opt("accept", "accept", "RELPATH"))
        .arg(flag("accept_all", "accept-all"))
        .group(ArgGroup::new("mode").args(["list", "check", "accept", "accept_all"]).multiple(false));
    let models = Command::new("models").arg(opt("harness", "harness", "HARNESS").required(true)).arg(flag("json", "json").required(true));
    let delegate = group("delegate", vec![models]);
    let add_harness = Command::new("add-harness").arg(required("harness").value_name("HARNESS")).arg(flag("dry_run", "dry-run"));
    let apply = Command::new("apply")
        .arg(opt("set", "set", "KEY=VALUE").action(clap::ArgAction::Append).value_parser(crate::import_cli::QuietParser(pm_core::import_rules::parse_conf_assignment)))
        .arg(flag("json", "json"));
    let upstream = group("upstream", vec![Command::new("show"), Command::new("set").arg(required("value"))]);
    group(
        "config",
        vec![
            repo,
            worktree,
            verify,
            alloc,
            release,
            status,
            Command::new("whoami"),
            task_command(),
            init_command(),
            delegate,
            sync_adapter,
            crate::update::update_command(),
            add_harness,
            apply,
            upstream,
        ],
    )
}

/// task 이름 하나를 받는 하위 명령.
fn named(name: &'static str) -> Command {
    Command::new(name).arg(required("name"))
}

/// `pm config task` 트리 — `new`·`end`·`close`·`reopen`·`prefix`·`branch` 와 `todo add`·`list`·`done`.
fn task_command() -> Command {
    let todo = group(
        "todo",
        vec![
            named("add").arg(required("text")),
            named("list"),
            named("done").arg(required("todo_id").value_name("ID").value_parser(slot_value)),
        ],
    );
    let reopen = named("reopen").arg(opt("archive", "archive", "<basename>"));
    let prefix = named("prefix").arg(required("value")).arg(opt("user_ack", "user-ack", "<prefix>"));
    let branch = named("branch")
        .arg(required("slot"))
        .arg(required("branch").value_parser(branch_value))
        .arg(opt("parent", "from", "<부모>").required(true).value_parser(branch_value));
    group("task", vec![named("new"), named("end"), named("close"), reopen, prefix, branch, todo])
}

/// `pm local-conf --keys [--json]` — 홈을 찾지 않는다.
pub fn local_conf_command() -> Command {
    Command::new("local-conf").arg(flag("keys", "keys").required(true)).arg(flag("json", "json"))
}

/// `pm local-conf` 해석(`--keys` 는 clap 이 필수로 확인했다).
pub fn parse_local_conf(matches: &ArgMatches) -> PmCommand {
    PmCommand::LocalConf { json: matches.get_flag("json") }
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

/// `pm config …` 해석. 하위 명령이 빠지면 `ConfigBare`(단말이면 콘솔, 아니면 도움말과 1), 그룹의 하위 동작이 빠지면 그룹 도움말과 0.
pub fn parse_config(matches: &ArgMatches) -> PmCommand {
    let Some((name, m)) = matches.subcommand() else {
        return PmCommand::ConfigBare { help: help_text(&["config"]) };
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
        "verify" => ConfigCommand::Verify { target: must(m, "target"), value: text(m, "value"), ci: text(m, "ci"), release: text(m, "release") },
        "alloc" => ConfigCommand::Alloc { repo: must(m, "repo"), task: must(m, "task"), folders: text(m, "folders") },
        "release" => ConfigCommand::Release { slot: must(m, "slot"), task: text(m, "task"), force: m.get_flag("force") },
        "status" => ConfigCommand::Status {
            json: m.get_flag("json"),
            with_remote: m.get_flag("with_remote"),
            with_board: m.get_flag("with_board"),
            with_adapters: m.get_flag("with_adapters"),
        },
        "sync-adapter-config" => ConfigCommand::SyncAdapterConfig(SyncAdapterArgs {
            list: m.get_flag("list"),
            check: m.get_flag("check"),
            accept: text(m, "accept"),
            accept_all: m.get_flag("accept_all"),
        }),
        "delegate" => {
            let Some((action, m)) = m.subcommand() else {
                return PmCommand::Help { text: help_text(&["config", "delegate"]), exit: Exit::Success };
            };
            match action {
                "models" => ConfigCommand::DelegateModels { harness: must(m, "harness") },
                other => unreachable!("정의하지 않은 delegate 하위 명령: {other}"),
            }
        }
        "whoami" => ConfigCommand::Whoami,
        "init" => ConfigCommand::Init(init_args(m)),
        crate::update::UPDATE_COMMAND => ConfigCommand::Update(crate::update::parse_update(m)),
        "add-harness" => ConfigCommand::AddHarness { harness: m.get_one::<String>("harness").cloned().unwrap_or_default(), dry_run: m.get_flag("dry_run") },
        "apply" => ConfigCommand::Apply {
            sets: pm_core::import_rules::merge_assignments(&m.get_many::<(String, String)>("set").map(|values| values.cloned().collect::<Vec<_>>()).unwrap_or_default()),
            json: m.get_flag("json"),
        },
        "upstream" => {
            let Some((action, m)) = m.subcommand() else {
                return PmCommand::Help { text: help_text(&["config", "upstream"]), exit: Exit::Success };
            };
            match action {
                "show" => ConfigCommand::UpstreamShow,
                "set" => ConfigCommand::UpstreamSet { value: must(m, "value") },
                other => unreachable!("정의하지 않은 upstream 하위 명령: {other}"),
            }
        }
        "task" => match parse_task(m) {
            Ok(command) => command,
            Err(help) => return help,
        },
        other => unreachable!("정의하지 않은 config 하위 명령: {other}"),
    };
    PmCommand::Config(command)
}

/// `pm config task …` 해석. 하위 동작이 빠진 `task`·`task todo` 는 그룹 도움말과 0.
fn parse_task(matches: &ArgMatches) -> Result<ConfigCommand, PmCommand> {
    let Some((action, m)) = matches.subcommand() else {
        return Err(PmCommand::Help { text: help_text(&["config", "task"]), exit: Exit::Success });
    };
    let name = || must(m, "name");
    Ok(match action {
        "new" => ConfigCommand::TaskNew { name: name() },
        "end" => ConfigCommand::TaskEnd { name: name() },
        "close" => ConfigCommand::TaskClose { name: name() },
        "reopen" => ConfigCommand::TaskReopen { name: name(), archive: text(m, "archive") },
        "prefix" => ConfigCommand::TaskPrefix { name: name(), value: must(m, "value"), user_ack: text(m, "user_ack") },
        "branch" => ConfigCommand::TaskBranch { name: name(), slot: must(m, "slot"), branch: must(m, "branch"), parent: must(m, "parent") },
        "todo" => {
            let Some((leaf, m)) = m.subcommand() else {
                return Err(PmCommand::Help { text: help_text(&["config", "task", "todo"]), exit: Exit::Success });
            };
            let name = must(m, "name");
            match leaf {
                "add" => ConfigCommand::TodoAdd { name, text: must(m, "text") },
                "list" => ConfigCommand::TodoList { name },
                "done" => ConfigCommand::TodoDone { name, todo_id: *m.get_one::<i64>("todo_id").expect("clap 이 확인한 필수 인자") },
                other => unreachable!("정의하지 않은 todo 하위 명령: {other}"),
            }
        }
        other => unreachable!("정의하지 않은 task 하위 명령: {other}"),
    })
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
    use crate::cli::{parse, BoardCommand, Invocation};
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
        let tool = match tool {
            "keys" => "local-conf",
            other => other,
        };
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
                ConfigCommand::Verify { target, value, .. } => object(vec![("command", s("verify")), ("target", s(target)), ("value", opt(value))]),
                ConfigCommand::Alloc { repo, task, folders } => {
                    object(vec![("command", s("alloc")), ("repo", s(repo)), ("task", s(task)), ("folders", opt(folders))])
                }
                ConfigCommand::Release { slot, task, force } => {
                    object(vec![("command", s("release")), ("slot", s(slot)), ("task", opt(task)), ("force", JValue::Bool(*force))])
                }
                // `with_board`·`with_adapters` 는 Python 사례 표에 칸이 없어 값에 싣지 않는다(`status_with_board_and_delegate_models_parse`,
                // `config_adapter::tests` 가 본다).
                ConfigCommand::Status { json, with_remote, with_board: _, with_adapters: _ } => object(vec![
                    ("command", s("status")),
                    ("json", JValue::Bool(*json)),
                    ("with_remote", JValue::Bool(*with_remote)),
                ]),
                ConfigCommand::DelegateModels { harness } => {
                    object(vec![("command", s("delegate")), ("delegate_command", s("models")), ("harness", s(harness)), ("json", JValue::Bool(true))])
                }
                ConfigCommand::Whoami => object(vec![("command", s("whoami"))]),
                ConfigCommand::TaskNew { name } => task_values("new", name, vec![]),
                ConfigCommand::TaskEnd { name } => task_values("end", name, vec![]),
                ConfigCommand::TaskClose { name } => task_values("close", name, vec![]),
                ConfigCommand::TaskReopen { name, archive } => task_values("reopen", name, vec![("archive", opt(archive))]),
                ConfigCommand::TaskPrefix { name, value, user_ack } => {
                    task_values("prefix", name, vec![("value", s(value)), ("user_ack", opt(user_ack))])
                }
                ConfigCommand::TaskBranch { name, slot, branch, parent } => {
                    task_values("branch", name, vec![("slot", s(slot)), ("branch", s(branch)), ("parent", s(parent))])
                }
                ConfigCommand::TodoAdd { name, text } => task_values("todo", name, vec![("todo_command", s("add")), ("text", s(text))]),
                ConfigCommand::TodoList { name } => task_values("todo", name, vec![("todo_command", s("list"))]),
                ConfigCommand::TodoDone { name, todo_id } => task_values(
                    "todo",
                    name,
                    vec![("todo_command", s("done")), ("todo_id", JValue::Int(i128::from(*todo_id)))],
                ),
                ConfigCommand::Init(a) => init_values(a),
                ConfigCommand::SyncAdapterConfig(a) => object(vec![
                    ("command", s("sync-adapter-config")),
                    ("list", JValue::Bool(a.list)),
                    ("check", JValue::Bool(a.check)),
                    ("accept", opt(&a.accept)),
                    ("accept_all", JValue::Bool(a.accept_all)),
                ]),
                ConfigCommand::Update(_) | ConfigCommand::AddHarness { .. } | ConfigCommand::Apply { .. } | ConfigCommand::UpstreamShow | ConfigCommand::UpstreamSet { .. } => {
                    panic!("값이 있는 해석이 아니다(Python 이 인자를 넘긴다)")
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
            PmCommand::LocalConf { json } => object(vec![("keys", JValue::Bool(true)), ("json", JValue::Bool(*json))]),
            PmCommand::Board(BoardCommand::Init(a)) => init_values(a),
            PmCommand::Board(_) | PmCommand::Session(_) | PmCommand::Bootstrap(_) | PmCommand::Delegate(_) | PmCommand::AdditionalReviewer(_) | PmCommand::Hook(_) | PmCommand::Help { .. } | PmCommand::ConfigBare { .. } | PmCommand::Handoff(_) | PmCommand::Finish(_) | PmCommand::Update(_) | PmCommand::Import(_) | PmCommand::Release(_) => panic!("값이 있는 해석이 아니다"),
            PmCommand::Log(_) | PmCommand::Adr(_) | PmCommand::Spike(_) | PmCommand::Domain(_) | PmCommand::CleanTmp(_) | PmCommand::Desktop => {
                panic!("값이 있는 해석이 아니다")
            }
        }
    }

    /// `init` 값(Python board init 칸과 이름).
    fn init_values(a: &InitArgs) -> JValue {
        object(vec![
            ("prefix", opt(&a.prefix)),
            ("user_ack", opt(&a.user_ack)),
            ("area", opt(&a.area)),
            ("owner", opt(&a.owner)),
            ("user", opt(&a.user)),
            ("repo", opt(&a.repo)),
            ("task", opt(&a.task)),
        ])
    }

    /// task 하위 명령 값(Python `task_command` 칸과 이름).
    fn task_values(action: &str, name: &str, mut extra: Vec<(&'static str, JValue)>) -> JValue {
        extra.extend([("command", s("task")), ("task_command", s(action)), ("name", s(name))]);
        object(extra)
    }

    /// Rust 결과: 해석 값이 있으면 ("ok", 값), 도움말이면 (종료 코드, null), 해석 오류면 (종료 코드, null). `status --with-remote` 를
    /// `--json` 없이 준 해석은 처리 함수 첫 줄이 종료 코드 2 로 멈추므로 2 로 센다(Python 사례 생성기와 같은 몫).
    fn outcome(tool: &str, args: &[String]) -> (String, JValue) {
        match parse(argv(tool, args)) {
            Ok(Invocation { command: PmCommand::Config(ConfigCommand::Status { json: false, with_remote, with_board, with_adapters }), .. })
                if with_remote || with_board || with_adapters =>
            {
                ("2".to_string(), JValue::Null)
            }
            Ok(Invocation { command: PmCommand::Help { exit, .. }, .. }) => (exit.code().to_string(), JValue::Null),
            // 단말이 아닌 인자 없는 `pm config` 는 도움말과 1(사례 생성기는 단말 아님).
            Ok(Invocation { command: PmCommand::ConfigBare { .. }, .. }) => (Exit::Rejected.code().to_string(), JValue::Null),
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

    const TASK_CASES: &str = include_str!("../tests/fixtures/task_arg_cases.tsv");

    /// R3-06 사례 가운데 Rust 판만 다른 11개와 Rust 결과(설계 5.2절: D2 하나, 끝 `--`, `py_int` 둘, D12 일곱). `--with-board` 는 R4-10,
    /// `--with-adapters` 는 R6-03 이 등록해 Python 과 같아졌다.
    const TASK_RUST_ONLY: [(&str, &str, Option<&str>); 11] = [
        ("config", r#"["status", "--json", "--from", "x"]"#, None),
        ("config", r#"["status", "--json", "--"]"#, Some(r#"{"command": "status", "json": true, "with_remote": false}"#)),
        ("config", r#"["task", "todo", "done", "t1", "３"]"#, None),
        ("config", r#"["task", "todo", "done", "t1", "99999999999999999999"]"#, None),
        ("keys", r#"["--json", "--keys"]"#, Some(r#"{"json": true, "keys": true}"#)),
        ("keys", r#"["--keys", "--json", "--json"]"#, Some(r#"{"json": true, "keys": true}"#)),
        ("keys", r#"["--k"]"#, Some(r#"{"json": false, "keys": true}"#)),
        ("keys", r#"["--keys", "--js"]"#, Some(r#"{"json": true, "keys": true}"#)),
        ("keys", r#"["-h"]"#, Some("0")),
        ("keys", r#"["--help"]"#, Some("0")),
        ("keys", r#"["--keys", "--keys"]"#, Some(r#"{"json": false, "keys": true}"#)),
    ];

    /// 인자 사례 139개(`tests/fixtures/task_arg_cases.tsv`, 생성기 `tools/twoway/gen_task_arg_cases.py`): Python 이 해석에 성공하면
    /// 같은 값, 도움말·해석 오류면 같은 종료 코드. Rust 판만 다른 사례는 표의 Rust 결과(값, 종료 코드 글, 없으면 해석 오류 2).
    /// `todo done` 의 ID 는 `py_int`(전각 숫자·i64 밖 값은 해석 오류), `local-conf` 는 `--keys` 필수, `task`·`task todo` 만은 0.
    #[test]
    fn task_argument_cases_match_python() {
        let mut checked = 0;
        let mut rust_only = 0;
        for line in TASK_CASES.lines() {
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
            if let Some((_, _, rust)) = TASK_RUST_ONLY.iter().find(|(t, a, _)| *t == tool && *a == args_json) {
                rust_only += 1;
                match rust {
                    Some(code) if code.len() == 1 => assert_eq!((rc.as_str(), values), (*code, JValue::Null), "{line}"),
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
        assert_eq!((checked, rust_only), (139, TASK_RUST_ONLY.len()));
    }

    /// 그룹 도움말(`task`·`task todo` 만은 0, 홈 찾기 전), `local-conf` 는 `--keys` 가 없으면 해석 오류 2.
    #[test]
    fn task_group_help_and_local_conf_requires_keys() {
        for (args, actions) in [(&["task"][..], &["new", "end", "close", "reopen", "prefix", "branch", "todo"][..]), (&["task", "todo"], &["add", "list", "done"])] {
            match config(args) {
                PmCommand::Help { text, exit } => {
                    assert_eq!(exit, Exit::Success, "{args:?}");
                    for action in actions {
                        assert!(text.contains(action), "{action}: {text}");
                    }
                }
                _ => panic!("그룹 도움말이어야 한다: {args:?}"),
            }
        }
        let keys = |args: &[&str]| parse(std::iter::once("pm").chain(std::iter::once("local-conf")).chain(args.iter().copied()).map(OsString::from).collect::<Vec<_>>());
        assert_eq!(keys(&[]).err().expect("해석 오류").exit_code(), 2);
        assert_eq!(keys(&["--json"]).err().expect("해석 오류").exit_code(), 2);
        assert!(matches!(keys(&["--keys"]).unwrap().command, PmCommand::LocalConf { json: false }));
    }

    fn config(args: &[&str]) -> PmCommand {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        parse(argv("config", &args)).unwrap_or_else(|e| panic!("{args:?}: {e}")).command
    }

    /// `test_main_no_args_non_tty_shows_help`(바꿔 옮김: R3-05 하위 명령만 도움말에 있다), `test_main_repo_without_add_shows_group_help`,
    /// `test_main_worktree_without_add_shows_group_help`, `test_dash_help_flag_exits_zero`.
    #[test]
    fn help_without_subcommand_and_group_help() {
        // 인자 없는 `pm config` 는 단말 판정을 `main_with` 가 한다(단말이 아니면 이 도움말과 1, R6-07 설계 11.2절).
        match config(&[]) {
            PmCommand::ConfigBare { help: text } => {
                assert!(text.starts_with("Usage: pm config [COMMAND]"), "{text}");
                for name in ["repo", "worktree", "verify", "alloc", "release", "upstream"] {
                    assert!(text.contains(&format!("  {name}")), "{name}: {text}");
                }
            }
            _ => panic!("도움말이어야 한다"),
        }
        for (group, actions) in [("repo", &["add", "protected", "list"][..]), ("worktree", &["add", "prune-stale", "remove"]), ("upstream", &["show", "set"])] {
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
    /// `test_cli_repo_protected_set_parses_value`, `test_repo_add_parser_base_optional` — `repo add` 의 값 인자와
    /// 앞부분 일치, 되풀이는 뒤 값, 빈 값, 빠진 `--base`, `repo list`·`repo protected` 값 하나와 둘.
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

    /// `test_argument_count_is_an_argparse_error` — 인자 수 어긋남은 해석 오류 2.
    #[test]
    fn unknown_flags_and_counts_are_parse_errors() {
        for args in [
            &["config", "verify", "a", "b", "c"][..],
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

    /// `status --with-board` 깃발(R4-10)과 `delegate models` 해석: `--harness`·`--json` 필수(없으면 2), 묶음만이면 도움말과 0, 하네스
    /// 이름은 해석 단계에서 고르지 않는다(지원 밖 이름은 처리 함수의 사용 오류 2, Python `cmd_delegate_models`).
    #[test]
    fn status_with_board_and_delegate_models_parse() {
        assert!(matches!(
            config(&["status", "--json", "--with-b"]),
            PmCommand::Config(ConfigCommand::Status { json: true, with_remote: false, with_board: true, with_adapters: false })
        ));
        match config(&["delegate", "models", "--harness", "Claude", "--json"]) {
            PmCommand::Config(ConfigCommand::DelegateModels { harness }) => assert_eq!(harness, "Claude"),
            _ => panic!("delegate models 가 아니다"),
        }
        match config(&["delegate"]) {
            PmCommand::Help { text, exit } => {
                assert_eq!(exit, Exit::Success);
                assert!(text.contains("models"), "{text}");
            }
            _ => panic!("묶음 도움말이어야 한다"),
        }
        for args in [&["config", "delegate", "models", "--json"][..], &["config", "delegate", "models", "--harness", "codex"], &["config", "delegate", "nope"]] {
            let argv: Vec<OsString> = std::iter::once("pm").chain(args.iter().copied()).map(OsString::from).collect();
            assert_eq!(parse(argv).err().expect("해석 오류").exit_code(), 2, "{args:?}");
        }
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
