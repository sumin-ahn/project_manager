//! `run` 이 부를 수 있는 `pm` 명령: 앞 낱말 묶음의 정확 일치와 파괴적 제거의 `--force` 거절, 그리고 미리보기의 인자.
//!
//! 앞 토큰 하나(`repo`, `task`)만 보면 그 무리 전체(`repo remove` 등)가 열리므로 묶음 전체를 맞춘다. `--force` 는 `config worktree
//! remove` 에서만 막는다(값 꼴 `--force=…` 포함). 열린 기록을 닫는 강제(`config release … --force`, `config task close`)와 맡은 일이 있는
//! 세션을 끝내는 강제(`session end … --force`)는 화면의 자리다. 뒤쪽은 `--user-ack` 를 만들지 않는다. 화면의 확인 대화가 돌려준 값이나
//! 미리보기에서 엔진이 준 낱말이 argv 에 실려 올 뿐이다.

use crate::failure::Failure;
use pm_manager_model::{ErrorKind, FIX_COMMANDS};

/// 화면이 부르는 명령의 앞 낱말(`pm` 뒤. 목록 차례가 거절 글의 차례다).
const ALLOWED_COMMANDS: [&[&str]; 18] = [
    &["config", "status"],
    &["config", "repo", "list"],
    &["config", "repo", "add"],
    &["config", "repo", "protected"],
    &["config", "worktree", "add"],
    &["config", "worktree", "remove"],
    &["config", "worktree", "prune-stale"],
    &["config", "add-harness"],
    &["config", "alloc"],
    &["config", "release"],
    &["config", "task", "new"],
    &["config", "task", "close"],
    &["config", "task", "prefix"],
    &["config", "task", "end"],
    &["config", "task", "reopen"],
    &["config", "task", "todo"],
    &["config", "verify"],
    &["session", "end"],
];
/// 이름 바꾸기 넷. 미리보기는 이것과 고치는 명령(`FIX_COMMANDS`)만 받고, `run` 도 둘 다 받는다.
const RENAME_COMMANDS: [&[&str]; 4] = [
    &["config", "task", "rename"],
    &["session", "rename"],
    &["board", "reid"],
    &["board", "prefix", "rename"],
];
const PREVIEW_FLAGS: [&str; 2] = ["--dry-run", "--json"];

/// 화면에 없는 깃발과 그것을 막는 명령(파괴적 제거 하나).
const FORBIDDEN_FLAG: &str = "--force";
/// 엔진(`infer_long_args`)이 옵션 이름으로 읽는 가장 짧은 꼴의 글자 수(`--` 와 한 글자).
const MIN_ABBREVIATED_FLAG: usize = 3;
const FORCE_FORBIDDEN_COMMANDS: [&[&str]; 1] = [&["config", "worktree", "remove"]];
/// 빈 argv 의 거절 글 자리.
const EMPTY_ARGV: &str = "(빈 인자)";

/// 그 목록에서 argv 의 앞 낱말이 정확히 맞는 묶음.
fn matched_in(commands: &[&'static [&'static str]], argv: &[String]) -> Option<&'static [&'static str]> {
    commands.iter().copied().find(|command| {
        argv.len() >= command.len() && argv.iter().zip(command.iter()).all(|(token, word)| token == word)
    })
}

pub(crate) fn matched_command(argv: &[String]) -> Option<&'static [&'static str]> {
    [&ALLOWED_COMMANDS[..], &RENAME_COMMANDS, &FIX_COMMANDS].into_iter().find_map(|commands| matched_in(commands, argv))
}

/// `--force` 를 막는 명령에서만 그 토큰 — 값 꼴(`--force=…`)과 엔진이 같은 옵션으로 읽는 줄임 꼴(`--forc`, `--fo`, `--f`,
/// `--forc=1`)까지. 첫 `=` 앞 이름이 3글자 이상이고 `--force` 의 앞부분이면 막는다(`--` 하나는 옵션 끝 표시라 뺀다).
pub(crate) fn forbidden_flag(argv: &[String]) -> Option<&str> {
    let command = matched_command(argv)?;
    if !FORCE_FORBIDDEN_COMMANDS.contains(&command) {
        return None;
    }
    argv.iter()
        .map(String::as_str)
        .find(|token| {
            let name = token.split('=').next().unwrap_or_default();
            name.len() >= MIN_ABBREVIATED_FLAG && FORBIDDEN_FLAG.starts_with(name)
        })
}

/// 부르지 않은 명령의 거절. `commands` 가 그 자리가 받는 명령이다.
fn not_called(argv: &[String], commands: &[&[&[&str]]]) -> Failure {
    let shown = if argv.is_empty() { EMPTY_ARGV.to_string() } else { argv.join(" ") };
    let allowed = commands.iter().flat_map(|list| list.iter()).map(|command| command.join(" ")).collect::<Vec<_>>().join(" · ");
    Failure::refused(ErrorKind::NotAllowed, format!("화면이 부르는 pm 명령이 아니다: {shown} (허용: {allowed})"))
}

/// 미리보기의 인자: 명령의 낱말 바로 뒤에 `--dry-run --json` 을 넣는다. 사람이 친 글이 무엇이든 그 앞에 있어 바꾸는 명령이 되지 않는다.
pub(crate) fn preview_args(argv: &[String]) -> Result<Vec<&str>, Failure> {
    let Some(command) = matched_in(&RENAME_COMMANDS, argv).or_else(|| matched_in(&FIX_COMMANDS, argv)) else {
        return Err(not_called(argv, &[&RENAME_COMMANDS, &FIX_COMMANDS]));
    };
    let typed = argv[command.len()..].iter().map(String::as_str);
    Ok(command.iter().copied().chain(PREVIEW_FLAGS).chain(typed).collect())
}

/// 띄우기 전 확인 — 허용 밖은 F10, `config worktree remove` 의 `--force` 는 F11.
pub(crate) fn checked_argv(argv: &[String]) -> Result<(), Failure> {
    if matched_command(argv).is_none() {
        return Err(not_called(argv, &[&ALLOWED_COMMANDS, &RENAME_COMMANDS, &FIX_COMMANDS]));
    }
    if let Some(flag) = forbidden_flag(argv) {
        return Err(Failure::refused(
            ErrorKind::ForbiddenFlag,
            format!(
                "{FORBIDDEN_FLAG} 는 이 명령에서 화면에 없다 — 받은 토큰 '{flag}'. 강제 슬롯 제거는 명령줄에서 사람이 직접 한다."
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(tokens: &[&str]) -> Vec<String> {
        tokens.iter().map(|token| token.to_string()).collect()
    }

    /// 화면이 실제로 보내는 argv 꼴 — 명령마다 하나.
    const SCREEN_ARGV: [&[&str]; 27] = [
        &["config", "status", "--json"],
        &["config", "repo", "list"],
        &["config", "repo", "add", "app", "--git", "/tmp/app.git", "--protected", "main"],
        &["config", "repo", "protected", "app", "main,release"],
        &["config", "worktree", "add", "app", "--readonly", "--user-ack", "app"],
        &["config", "worktree", "remove", "work/app_1"],
        &["config", "worktree", "prune-stale"],
        &["config", "add-harness", "codex"],
        &["config", "alloc", "app", "--task", "t1"],
        &["config", "release", "work/app_1", "--task", "t1"],
        &["config", "task", "new", "t1"],
        &["config", "task", "close", "t1"],
        &["config", "task", "prefix", "t1", "dm", "--user-ack", "dm"],
        &["config", "task", "end", "t1"],
        &["config", "task", "reopen", "t1"],
        &["config", "task", "todo", "add", "t1", "할 일 한 줄"],
        &["config", "verify", "app", "command: make test"],
        &["session", "end", "developer-order", "--task", "main", "--force"],
        &["config", "task", "rename", "t1", "t2"],
        &["session", "rename", "developer-order", "developer-cart", "--task", "main"],
        &["board", "reid", "T-0012=T-0112"],
        &["board", "prefix", "rename", "ACME", "SHOP", "--user-ack", "SHOP"],
        &["board", "edit", "--json", "T-0421", "--move-to=coupon"],
        &["board", "discard", "--json", "T-0421", "--reason=--force"],
        &["board", "reopen", "--json", "T-0421", "--reason=필요하다"],
        &["board", "prefix", "set", "--json", "pay", "T-0421", "--user-ack", "pay"],
        &["undo", "--json", "1a2b3c4"],
    ];

    #[test]
    fn the_screen_argv_of_all_commands_passes_the_check() {
        for tokens in SCREEN_ARGV {
            assert_eq!(checked_argv(&argv(tokens)), Ok(()), "{tokens:?}");
        }
        let matched: Vec<_> = SCREEN_ARGV.iter().map(|tokens| matched_command(&argv(tokens)).expect("허용")).collect();
        assert_eq!(matched, [&ALLOWED_COMMANDS[..], &RENAME_COMMANDS[..], &FIX_COMMANDS[..]].concat());
    }

    #[test]
    fn the_first_token_alone_does_not_open_the_family() {
        for tokens in [&["config"][..], &["config", "repo"], &["config", "repo", "remove", "app"], &["config", "task"],
                       &["config", "task", "archive", "t1"], &["config", "worktree"], &["config", "worktree", "list"], &["config", "statusx"],
                       &["--home", "/x", "config", "status"], &["repo", "list"], &["task", "end", "t1"], &["session"],
                       &["session", "assign", "developer", "T-0001"], &["session", "send", "developer", "글"], &["board", "new", "글"],
                       &["board", "claim", "T-0001"], &["board", "complete", "T-0001"], &["board", "unclaim", "T-0001"], &["board", "cluster", "new", "x"],
                       &["board", "prefix"], &["board", "prefix", "merge", "a", "b"]] {
            assert_eq!(matched_command(&argv(tokens)), None, "{tokens:?}");
        }
    }

    /// 미리보기는 이름 바꾸기와 고치는 명령만 받고, 깃발이 사람이 친 글보다 앞에 있다.
    #[test]
    fn the_preview_flags_come_before_what_a_person_typed() {
        for (tokens, want) in [
            (&["board", "reid", "T-0012=--"][..], &["board", "reid", "--dry-run", "--json", "T-0012=--"][..]),
            (&["board", "prefix", "rename", "--", "x"], &["board", "prefix", "rename", "--dry-run", "--json", "--", "x"]),
            (&["config", "task", "rename", "a", "b c"], &["config", "task", "rename", "--dry-run", "--json", "a", "b c"]),
            (&["session", "rename", "a", "b", "--task", "t"], &["session", "rename", "--dry-run", "--json", "a", "b", "--task", "t"]),
            (&["board", "discard", "T-1", "--reason=--json"], &["board", "discard", "--dry-run", "--json", "T-1", "--reason=--json"]),
            (&["undo", "1a2b3c4"], &["undo", "--dry-run", "--json", "1a2b3c4"]),
        ] {
            assert_eq!(preview_args(&argv(tokens)).expect("미리보기"), want, "{tokens:?}");
        }
        for tokens in [&["session", "end", "developer"][..], &["config", "task", "end", "t1"], &["board", "prefix", "merge", "a", "b"], &["board", "claim", "T-1"], &[]] {
            assert_eq!(preview_args(&argv(tokens)).unwrap_err().kind, ErrorKind::NotAllowed, "{tokens:?}");
        }
    }

    #[test]
    fn the_force_scan_reads_value_forms_too() {
        let remove = |rest: &[&str]| argv(&[&["config", "worktree", "remove"], rest].concat());
        assert_eq!(forbidden_flag(&remove(&["s", "--force"])), Some("--force"));
        assert_eq!(forbidden_flag(&remove(&["s", "--force=1"])), Some("--force=1"));
        assert_eq!(forbidden_flag(&remove(&["s", "--force="])), Some("--force="));
        assert_eq!(forbidden_flag(&remove(&["s", "--forced-note"])), None);
        for abbreviated in ["--forc", "--fo", "--f", "--forc=1"] {
            assert_eq!(forbidden_flag(&remove(&["s", abbreviated])), Some(abbreviated), "{abbreviated}");
        }
        assert_eq!(forbidden_flag(&remove(&["--", "s"])), None);
        for tokens in [&["config", "release", "s", "--forc"][..], &["config", "release", "s", "--force"],
                       &["config", "task", "close", "demo", "--force"], &["session", "end", "developer", "--force"]] {
            assert_eq!(forbidden_flag(&argv(tokens)), None, "{tokens:?}");
        }
    }

    #[test]
    fn the_refusals_name_the_command_and_the_allowed_ones() {
        let outside = checked_argv(&argv(&["config", "repo", "remove", "x"])).unwrap_err();
        assert_eq!(outside.to_json().to_string(), concat!(
            r#"{"error":{"kind":"not-allowed","message":"화면이 부르는 pm 명령이 아니다: config repo remove x (허용: config status · "#,
            r#"config repo list · config repo add · config repo protected · config worktree add · config worktree remove · "#,
            r#"config worktree prune-stale · config add-harness · config alloc · config release · config task new · config task close · "#,
            r#"config task prefix · config task end · config task reopen · config task todo · config verify · session end · "#,
            r#"config task rename · session rename · board reid · board prefix rename · board edit · board discard · board reopen · board prefix set · undo)","stderr":"","rc":2}}"#));
        let empty = checked_argv(&[]).unwrap_err();
        assert!(empty.message.starts_with("화면이 부르는 pm 명령이 아니다: (빈 인자) (허용: config status · "), "{}", empty.message);
        let force = checked_argv(&argv(&["config", "worktree", "remove", "s", "--force=1"])).unwrap_err();
        assert_eq!(force.to_json().to_string(), concat!(
            r#"{"error":{"kind":"forbidden-flag","message":"--force 는 이 명령에서 화면에 없다 — 받은 토큰 '--force=1'. "#,
            r#"강제 슬롯 제거는 명령줄에서 사람이 직접 한다.","stderr":"","rc":2}}"#));
    }
}
