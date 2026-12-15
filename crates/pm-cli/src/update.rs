//! `pm [--home <경로>] update [--dry-run] [--changes]` 와 같은 정의를 쓰는 `pm config update` (Python `cli/update_cmd.py` 의 인자 해석,
//! `cli/config_install.cmd_update`, R6-06 설계 7장). 차례는 pm-infra `update::run_update` 다.
//!
//! 없는 인자(`--from`·`--target`·`--into`·`--all-targets`·`--paths`·`--count-only`·`--log`)는 clap 해석 오류 2 다(K1, P2~P4). Ctrl+C 처리기는
//! 명령마다 한 번 걸고, 깃발이 선 뒤에는 어느 갈래로 끝나든 130 이다(엔진 오류·거절 줄은 낸 뒤).

use clap::{Arg, ArgAction, ArgMatches, Command};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::process::InterruptGuard;
use pm_infra::update::{run_update, UpdateOptions};

/// 하위 명령 이름(뿌리와 `config` 아래).
pub(crate) const UPDATE_COMMAND: &str = "update";
const DRY_RUN: &str = "dry_run";
const CHANGES: &str = "changes";

/// 인자 정의 하나 — 뿌리 `update` 와 `config update` 가 같이 쓴다.
pub(crate) fn update_command() -> Command {
    Command::new(UPDATE_COMMAND)
        .arg(Arg::new(DRY_RUN).long("dry-run").action(ArgAction::SetTrue))
        .arg(Arg::new(CHANGES).long("changes").action(ArgAction::SetTrue))
}

/// 해석 — `--changes` 와 `--dry-run` 을 함께 주면 `--changes` 만 본다(차례에서 정한다).
pub(crate) fn parse_update(matches: &ArgMatches) -> UpdateOptions {
    UpdateOptions { dry_run: matches.get_flag(DRY_RUN), changes: matches.get_flag(CHANGES) }
}

/// 명령 진입 — 처리기를 걸고 차례를 돈다. 종료 코드는 한 곳(`finish`)에서 정한다.
pub(crate) fn run(ctx: &Ctx, options: UpdateOptions) -> Result<Exit, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OSError", error.to_string()))?;
    let result = run_update(ctx, options, &|| guard.interrupted(), Some(&guard));
    finish(ctx, result, guard.interrupted())
}

/// 깃발이 섰으면 130(거절·엔진 오류 줄은 낸 뒤).
fn finish(ctx: &Ctx, result: Result<Exit, PmError>, interrupted: bool) -> Result<Exit, PmError> {
    if !interrupted {
        return result;
    }
    match result {
        Err(PmError::Reject(text)) => ctx.out.err_line(&text),
        Err(PmError::Engine(error)) => error.lines().iter().for_each(|line| ctx.out.err_line(line)),
        Ok(_) => {}
    }
    Ok(Exit::Interrupted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, PmCommand};
    use crate::config_cli::ConfigCommand;
    use crate::test_git::{ScriptedGit, TestHome};
    use std::ffi::OsString;

    fn options(args: &[&str]) -> Result<(UpdateOptions, UpdateOptions), (i32, i32)> {
        let argv = |prefix: &[&str]| -> Vec<OsString> { ["pm"].iter().chain(prefix).chain(args).map(OsString::from).collect() };
        let root = parse(argv(&["update"]));
        let config = parse(argv(&["config", "update"]));
        match (root, config) {
            (Ok(root), Ok(config)) => {
                let PmCommand::Update(root) = root.command else { panic!("update 가 아니다") };
                let PmCommand::Config(ConfigCommand::Update(config)) = config.command else { panic!("config update 가 아니다") };
                Ok((root, config))
            }
            (root, config) => Err((root.err().map_or(0, |error| error.exit_code()), config.err().map_or(0, |error| error.exit_code()))),
        }
    }

    /// 두 자리가 같은 해석이고, 없는 인자 일곱은 둘 다 2 다. 깃발이 서면 엔진 오류여도 130 이다.
    #[test]
    fn both_places_parse_alike_and_interrupt_wins() {
        let plain = UpdateOptions::default();
        assert_eq!(options(&[]), Ok((plain, plain)));
        let both = UpdateOptions { dry_run: true, changes: true };
        assert_eq!(options(&["--dry-run", "--changes"]), Ok((both, both)));
        for bad in [&["--from", "x"][..], &["--target", "x"], &["--into", "x"], &["--all-targets"], &["--paths", "x"], &["--count-only"], &["--log"]] {
            assert_eq!(options(bad), Err((2, 2)), "{bad:?}");
        }
        let home = TestHome::new();
        let git = ScriptedGit::new();
        let ctx = home.ctx(&git);
        let error = PmError::Engine(EngineError::new("OSError", "x"));
        assert_eq!(finish(&ctx, Err(error), true).unwrap(), Exit::Interrupted);
        assert_eq!(finish(&ctx, Ok(Exit::Rejected), true).unwrap(), Exit::Interrupted);
        assert_eq!(finish(&ctx, Ok(Exit::Success), false).unwrap(), Exit::Success);
        assert_eq!(home.take().1, "[엔진 오류] OSError: x\n");
    }
}
