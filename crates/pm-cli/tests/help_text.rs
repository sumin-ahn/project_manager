//! 도움말에 보이는 명령과 인자에는 한 줄 설명이 있다(T-1196). 명령의 목록을 적지 않고 명령 나무를 걸으므로 새 명령이 저절로 든다.

use clap::{Arg, Command};

/// 곧 지울 명령이라 설명을 적지 않는 것(T-1200). 명령이 없어지면 이 줄도 지운다.
const LEAVING: [&str; 2] = ["pm delegate", "pm hook opencode delegate-channel"];
/// 고르는 기준을 인자 목록 뒤에 적는 명령.
const CHOOSING: [&str; 4] = ["pm adr new", "pm board new", "pm config verify", "pm spike new"];

/// 보이는 명령을 모두 지난다. 숨긴 명령의 안으로는 가지 않는다.
fn walk(command: &Command, path: &str, visit: &mut dyn FnMut(&str, &Command)) {
    visit(path, command);
    for sub in command.get_subcommands().filter(|sub| !sub.is_hide_set()) {
        walk(sub, &format!("{path} {}", sub.get_name()), visit);
    }
}

fn one_line(text: Option<String>) -> bool {
    text.is_some_and(|text| !text.trim().is_empty() && !text.contains('\n'))
}

/// 인자의 이름. 빌드하지 않은 명령 나무의 인자는 `Display` 로 쓰면 clap 이 panic 한다.
fn argument_name(arg: &Arg) -> String {
    arg.get_long().map(|long| format!("--{long}")).unwrap_or_else(|| format!("<{}>", arg.get_id()))
}

/// 설명이 비었거나 한 줄이 아닌 것의 이름. 예: `pm board idea`, `pm board new --tier`, `pm board show <id>`
fn problems(root: &Command) -> Vec<String> {
    let mut found = Vec::new();
    walk(root, root.get_name(), &mut |path, command| {
        if LEAVING.iter().any(|leaving| path == *leaving || path.starts_with(&format!("{leaving} "))) {
            return;
        }
        if !one_line(command.get_about().map(ToString::to_string)) {
            found.push(path.to_string());
        }
        for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
            if !one_line(arg.get_help().map(ToString::to_string)) {
                found.push(format!("{path} {}", argument_name(arg)));
            }
        }
    });
    found
}

#[test]
fn every_command_and_argument_says_what_it_does() {
    let found = problems(&pm_cli::cli::command());
    assert!(found.is_empty(), "설명이 비었거나 한 줄이 아니다. `about` 이나 `help` 를 적는다:\n{}", found.join("\n"));
}

#[test]
fn a_new_command_without_help_is_found() {
    let told = |name: &'static str| Command::new(name).about("설명");
    let root = told("pm")
        .subcommand(Command::new("bare").arg(Arg::new("id")).arg(Arg::new("flag").long("flag").help("설명")))
        .subcommand(told("two-lines").about("첫 줄\n둘째 줄"))
        .subcommand(told("args").arg(Arg::new("tier").long("tier")).arg(Arg::new("secret").long("secret").hide(true)).arg(Arg::new("text").help("첫 줄\n둘째 줄")))
        .subcommand(Command::new("hidden").hide(true).subcommand(Command::new("inner")))
        .subcommand(Command::new("delegate").subcommand(Command::new("run").arg(Arg::new("id"))))
        .subcommand(Command::new("delegates"));
    assert_eq!(problems(&root), ["pm bare", "pm bare <id>", "pm two-lines", "pm args --tier", "pm args <text>", "pm delegates"]);
}

/// 빼면 막아 줄 것으로 읽히거나 적은 것이 사라지는 인자는 그 조건을 설명에 적는다.
#[test]
fn conditions_that_change_the_result_are_said() {
    let root = pm_cli::cli::command();
    let help = |path: &[&str], id: &str| {
        let command = path.iter().fold(&root, |command, name| command.find_subcommand(name).unwrap_or_else(|| panic!("없는 명령: {name}")));
        let arg = command.get_arguments().find(|arg| arg.get_id().as_str() == id).unwrap_or_else(|| panic!("없는 인자: {path:?} {id}"));
        arg.get_help().map(ToString::to_string).unwrap_or_default()
    };
    for (path, id, said) in [
        (&["config", "release"][..], "task", "주지 않으면 누가 빌렸는지 보지 않고"),
        (&["config", "release"], "force", "`--task` 를 함께 주어도"),
        (&["board", "unclaim"], "reason", "`--takeover` 일 때 티켓에 남는다"),
        (&["session", "submit"], "rest", "따로 맡은 일이 둘 이상이면 적는다"),
    ] {
        let help = help(path, id);
        assert!(help.contains(said), "{path:?} {id}: {help}");
    }
}

#[test]
fn exceptions_and_choices_name_real_commands() {
    let mut seen = std::collections::BTreeMap::new();
    let root = pm_cli::cli::command();
    walk(&root, root.get_name(), &mut |path, command| {
        seen.insert(path.to_string(), command.get_after_help().map(ToString::to_string));
    });
    for path in LEAVING {
        assert!(seen.contains_key(path), "없는 명령이 예외로 남았다. `LEAVING` 에서 지운다: {path}");
    }
    for path in CHOOSING {
        let guide = seen.get(path).unwrap_or_else(|| panic!("없는 명령이다: {path}"));
        assert!(guide.as_deref().is_some_and(|guide| guide.lines().count() >= 2), "고르는 기준이 없다: {path}");
    }
    let tier = seen["pm board new"].as_deref().unwrap();
    assert!(tier.contains("PM 이 맡기지 않고 바로 고칠 일이면 pm-direct") && !tier.contains("파일 둘"), "{tier}");
}
