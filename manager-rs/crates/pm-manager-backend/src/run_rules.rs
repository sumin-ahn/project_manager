//! `run` 이 부를 수 있는 `config` 명령 — 앞 토큰 묶음 17개의 정확 일치와 파괴적 제거의 `--force` 거절 (Python `bridge_run`).
//!
//! 앞 토큰 하나(`repo`, `task`)만 보면 그 무리 전체(`repo remove` 등)가 열리므로 묶음 전체를 맞춘다. `--force` 는 `worktree
//! remove` 에서만 막는다(값 꼴 `--force=…` 포함). 열린 기록을 닫는 강제(`release … --force`, `task close`)는 화면의 자리다.
//! 뒤쪽은 `--user-ack` 를 만들지 않는다 — 화면의 확인 대화가 돌려준 값이 argv 에 실려 올 뿐이다.

use crate::failure::Failure;
use pm_manager_model::ErrorKind;

/// 화면이 부르는 명령의 앞 토큰 묶음(목록 차례가 거절 글의 차례다).
pub(crate) const ALLOWED_COMMANDS: [&[&str]; 17] = [
    &["status"],
    &["repo", "list"],
    &["repo", "add"],
    &["repo", "protected"],
    &["worktree", "add"],
    &["worktree", "remove"],
    &["worktree", "prune-stale"],
    &["add-harness"],
    &["alloc"],
    &["release"],
    &["task", "new"],
    &["task", "close"],
    &["task", "prefix"],
    &["task", "end"],
    &["task", "reopen"],
    &["task", "todo"],
    &["verify"],
];

/// 화면에 없는 깃발과 그것을 막는 명령(파괴적 제거 하나).
const FORBIDDEN_FLAG: &str = "--force";
/// 엔진(`infer_long_args`)이 옵션 이름으로 읽는 가장 짧은 꼴의 글자 수(`--` 와 한 글자).
const MIN_ABBREVIATED_FLAG: usize = 3;
const FORCE_FORBIDDEN_COMMANDS: [&[&str]; 1] = [&["worktree", "remove"]];
/// 빈 argv 의 거절 글 자리.
const EMPTY_ARGV: &str = "(빈 인자)";

/// argv 의 앞 토큰이 정확히 맞는 허용 묶음.
pub(crate) fn matched_command(argv: &[String]) -> Option<&'static [&'static str]> {
    ALLOWED_COMMANDS.into_iter().find(|command| {
        argv.len() >= command.len() && argv.iter().zip(command.iter()).all(|(token, word)| token == word)
    })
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

fn command_list() -> String {
    ALLOWED_COMMANDS.iter().map(|command| command.join(" ")).collect::<Vec<_>>().join(" · ")
}

/// 띄우기 전 확인 — 허용 밖은 F10, `worktree remove` 의 `--force` 는 F11.
pub(crate) fn checked_argv(argv: &[String]) -> Result<(), Failure> {
    if matched_command(argv).is_none() {
        let shown = if argv.is_empty() { EMPTY_ARGV.to_string() } else { argv.join(" ") };
        return Err(Failure::refused(
            ErrorKind::NotAllowed,
            format!("화면이 부르는 pm config 명령이 아니다: {shown} (허용: {})", command_list()),
        ));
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

    /// 화면이 실제로 보내는 argv 꼴 — 명령마다 하나(Python 시험의 `SCREEN_ARGV` 와 같은 값).
    pub(crate) const SCREEN_ARGV: [&[&str]; 17] = [
        &["status", "--json"],
        &["repo", "list"],
        &["repo", "add", "app", "--git", "/tmp/app.git", "--protected", "main"],
        &["repo", "protected", "app", "main,release"],
        &["worktree", "add", "app", "--readonly", "--user-ack", "app"],
        &["worktree", "remove", "work/app_1"],
        &["worktree", "prune-stale"],
        &["add-harness", "codex"],
        &["alloc", "app", "--task", "t1"],
        &["release", "work/app_1", "--task", "t1"],
        &["task", "new", "t1"],
        &["task", "close", "t1"],
        &["task", "prefix", "t1", "dm", "--user-ack", "dm"],
        &["task", "end", "t1"],
        &["task", "reopen", "t1"],
        &["task", "todo", "add", "t1", "할 일 한 줄"],
        &["verify", "app", "command: make test"],
    ];

    #[test]
    fn the_screen_argv_of_all_commands_passes_the_check() {
        for tokens in SCREEN_ARGV {
            assert_eq!(checked_argv(&argv(tokens)), Ok(()), "{tokens:?}");
        }
        let matched: Vec<_> = SCREEN_ARGV.iter().map(|tokens| matched_command(&argv(tokens)).expect("허용")).collect();
        assert_eq!(matched, ALLOWED_COMMANDS.to_vec());
    }

    #[test]
    fn the_first_token_alone_does_not_open_the_family() {
        for tokens in [&["repo"][..], &["repo", "remove", "app"], &["task"], &["task", "archive", "t1"], &["worktree"],
                       &["worktree", "list"], &["statusx"], &["--home", "/x", "status"]] {
            assert_eq!(matched_command(&argv(tokens)), None, "{tokens:?}");
        }
    }

    #[test]
    fn the_force_scan_reads_value_forms_too() {
        assert_eq!(forbidden_flag(&argv(&["worktree", "remove", "s", "--force"])), Some("--force"));
        assert_eq!(forbidden_flag(&argv(&["worktree", "remove", "s", "--force=1"])), Some("--force=1"));
        assert_eq!(forbidden_flag(&argv(&["worktree", "remove", "s", "--force="])), Some("--force="));
        assert_eq!(forbidden_flag(&argv(&["worktree", "remove", "s", "--forced-note"])), None);
        for abbreviated in ["--forc", "--fo", "--f", "--forc=1"] {
            assert_eq!(forbidden_flag(&argv(&["worktree", "remove", "s", abbreviated])), Some(abbreviated), "{abbreviated}");
        }
        assert_eq!(forbidden_flag(&argv(&["worktree", "remove", "--", "s"])), None);
        assert_eq!(forbidden_flag(&argv(&["release", "s", "--forc"])), None);
        assert_eq!(forbidden_flag(&argv(&["release", "s", "--force"])), None);
        assert_eq!(forbidden_flag(&argv(&["task", "close", "demo", "--force"])), None);
    }

    #[test]
    fn the_refusal_messages_are_byte_for_byte_the_python_ones() {
        let outside = checked_argv(&argv(&["repo", "remove", "x"])).unwrap_err();
        assert_eq!(outside.to_json().to_string(), concat!(
            r#"{"error":{"kind":"not-allowed","message":"화면이 부르는 pm config 명령이 아니다: repo remove x (허용: status · "#,
            r#"repo list · repo add · repo protected · worktree add · worktree remove · worktree prune-stale · add-harness · "#,
            r#"alloc · release · task new · task close · task prefix · task end · task reopen · task todo · verify)","#,
            r#""stderr":"","rc":2}}"#));
        let empty = checked_argv(&[]).unwrap_err();
        assert!(empty.message.starts_with("화면이 부르는 pm config 명령이 아니다: (빈 인자) (허용: status · "), "{}", empty.message);
        let force = checked_argv(&argv(&["worktree", "remove", "s", "--force=1"])).unwrap_err();
        assert_eq!(force.to_json().to_string(), concat!(
            r#"{"error":{"kind":"forbidden-flag","message":"--force 는 이 명령에서 화면에 없다 — 받은 토큰 '--force=1'. "#,
            r#"강제 슬롯 제거는 명령줄에서 사람이 직접 한다.","stderr":"","rc":2}}"#));
    }
}
