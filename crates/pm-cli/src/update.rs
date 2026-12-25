//! `pm [--home <경로>] update [--to vX.Y.Z | --from <checkout> | --finish] [--dry-run] [--changes]`, `pm update --check [--json]` 와 같은
//! 정의를 쓰는 `pm config update` (R6-06 설계 7장, R6-07 설계 8장, T-1167, T-1181). 차례는 pm-infra `engine_update::run_engine_update`
//! 다. 프로젝트 밖에서는 이 PC 의 pm 만 올린다.
//!
//! `--to`·`--from`·`--finish`·`--changes`·`--check` 는 서로 함께 쓰지 못하고 `--check` 는 `--dry-run` 과도 못 쓴다(clap 해석 오류 2).
//! `--json` 은 `--check` 와만 쓴다. 숨은 `--v1-dirty <목록 파일>` 은 1.11 같은 실행 넘어가기가 v1 홈의 다리에 넘기는 인자라 다른 인자와 함께
//! 쓰지 못한다(N4, v2.1.0 에서 다리와 함께 지운다). `--to` 값이 `vX.Y.Z` 꼴이 아니면 2. 없는 인자
//! (`--target`·`--into`·`--all-targets`·`--paths`·`--count-only`·`--log`)도 2 다. Ctrl+C 처리기는 명령마다 한 번 걸고, 깃발이 선 뒤에는
//! 어느 갈래로 끝나든 130 이다(엔진 오류·거절 줄은 낸 뒤).

use clap::{Arg, ArgAction, ArgMatches, Command};
use pm_core::engine_pin::version_key;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::engine_check::CheckForm;
use pm_infra::engine_update::{run_engine_update, EngineUpdateOptions, UpdatePlace, UpdateRun, UpdateSource};
use pm_infra::env::Env;
use pm_infra::git::GitRunner;
use pm_infra::out::Out;
use pm_infra::process::InterruptGuard;
use std::path::{Path, PathBuf};

/// 하위 명령 이름(뿌리와 `config` 아래).
pub(crate) const UPDATE_COMMAND: &str = "update";
const DRY_RUN: &str = "dry_run";
const CHANGES: &str = "changes";
const TO: &str = "to";
const FROM: &str = "from";
const FINISH: &str = "finish";
const CHECK: &str = "check";
const JSON: &str = "json";
const V1_DIRTY: &str = "v1_dirty";
/// 원본·완료·확인을 고르는 인자 — 서로 함께 쓰지 못하고 `--changes` 와도 못 쓴다.
const EXCLUSIVE: [&str; 5] = [TO, FROM, FINISH, CHANGES, CHECK];

/// `--to` 값 확인 — `vX.Y.Z` 꼴만.
fn release_version(value: &str) -> Result<String, String> {
    match version_key(value) {
        Some(_) => Ok(value.to_string()),
        None => Err(format!("판은 vX.Y.Z 꼴이어야 한다: '{value}'")),
    }
}

/// 인자 정의 하나 — 뿌리 `update` 와 `config update` 가 같이 쓴다.
pub(crate) fn update_command() -> Command {
    let exclusive = |name: &'static str| EXCLUSIVE.iter().copied().filter(move |other| *other != name);
    Command::new(UPDATE_COMMAND)
        .about("이 PC 의 `pm` 을 최신 판으로 바꾸고 이 프로젝트의 파일을 맞춘다.")
        .arg(Arg::new(DRY_RUN).long("dry-run").action(ArgAction::SetTrue).help("바꾸지 않고 무엇을 할지만 보인다"))
        .arg(Arg::new(CHANGES).long("changes").action(ArgAction::SetTrue).conflicts_with_all(exclusive(CHANGES)).help("출하본과 이 프로젝트 파일의 차이를 보인다. 바꾸지 않는다"))
        .arg(Arg::new(TO).long("to").value_name("vX.Y.Z").value_parser(release_version).conflicts_with_all(exclusive(TO)).help("최신 판 대신 이 판을 받는다"))
        .arg(Arg::new(FROM).long("from").value_name("checkout").value_parser(clap::value_parser!(PathBuf)).conflicts_with_all(exclusive(FROM)).help("받지 않고 이 checkout 에서 빌드한 `pm` 을 쓴다"))
        .arg(Arg::new(FINISH).long("finish").action(ArgAction::SetTrue).conflicts_with_all(exclusive(FINISH)).help("`pm` 은 그대로 두고 프로젝트 파일만 맞춘다"))
        .arg(Arg::new(CHECK).long("check").action(ArgAction::SetTrue).conflicts_with_all(exclusive(CHECK)).conflicts_with(DRY_RUN).help("새 판이 있는지만 본다"))
        // clap 은 필요 인자가 다른 인자와 충돌하면 그 요구를 보지 않는다 — `--dry-run --json` 이 받아지지 않게 충돌도 직접 적는다.
        .arg(Arg::new(JSON).long("json").action(ArgAction::SetTrue).requires(CHECK).conflicts_with_all([DRY_RUN, TO, FROM, FINISH, CHANGES]).help("`--check` 의 결과를 JSON 으로 낸다"))
        .arg(
            Arg::new(V1_DIRTY)
                .long("v1-dirty")
                .value_name("목록 파일")
                .value_parser(clap::value_parser!(PathBuf))
                .hide(true)
                .conflicts_with_all([DRY_RUN, CHANGES, TO, FROM, FINISH, CHECK, JSON]),
        )
}

/// 해석.
pub(crate) fn parse_update(matches: &ArgMatches) -> EngineUpdateOptions {
    let source = match (matches.get_one::<String>(TO), matches.get_one::<PathBuf>(FROM)) {
        (Some(version), _) => Some(UpdateSource::Tag(version.clone())),
        (None, Some(path)) => Some(UpdateSource::Checkout(path.clone())),
        (None, None) => None,
    };
    let check = matches.get_flag(CHECK).then(|| if matches.get_flag(JSON) { CheckForm::Json } else { CheckForm::Line });
    EngineUpdateOptions {
        source,
        finish: matches.get_flag(FINISH),
        dry_run: matches.get_flag(DRY_RUN),
        changes: matches.get_flag(CHANGES),
        check,
        v1_dirty: matches.get_one::<PathBuf>(V1_DIRTY).cloned(),
    }
}

/// 프로젝트 안 명령 진입 — 처리기를 걸고 차례를 돈다. 종료 코드는 한 곳(`finish`)에서 정한다.
pub(crate) fn run(ctx: &Ctx, options: &EngineUpdateOptions) -> Result<Exit, PmError> {
    run_reporting(ctx, options).map(|run| run.exit)
}

/// 프로젝트 밖 명령 진입 — 이 PC 의 pm 만 올린다.
pub(crate) fn run_outside(env: &Env, cwd: &Path, out: &Out, git: &dyn GitRunner, options: &EngineUpdateOptions) -> Result<Exit, PmError> {
    run_at(UpdatePlace::Pc { env, cwd, out, git }, out, options).map(|run| run.exit)
}

/// 콘솔 `[u]` 도 쓰는 진입 — 설치본을 바꿨는지도 돌려준다.
pub(crate) fn run_reporting(ctx: &Ctx, options: &EngineUpdateOptions) -> Result<UpdateRun, PmError> {
    run_at(UpdatePlace::Project(ctx), ctx.out, options)
}

fn run_at(place: UpdatePlace<'_>, out: &Out, options: &EngineUpdateOptions) -> Result<UpdateRun, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let result = run_engine_update(place, &crate::engine_identity(), options, &guard);
    let replaced = result.as_ref().is_ok_and(|run| run.replaced);
    finish(out, result.map(|run| run.exit), guard.interrupted()).map(|exit| UpdateRun { exit, replaced })
}

/// 깃발이 섰으면 130(거절·엔진 오류 줄은 낸 뒤).
fn finish(out: &Out, result: Result<Exit, PmError>, interrupted: bool) -> Result<Exit, PmError> {
    if !interrupted {
        return result;
    }
    match result {
        Err(PmError::Reject(text)) => out.err_line(&text),
        Err(PmError::Engine(error)) => error.lines().iter().for_each(|line| out.err_line(line)),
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

    fn options(args: &[&str]) -> Result<(EngineUpdateOptions, EngineUpdateOptions), (i32, i32)> {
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

    /// 두 자리가 같은 해석이고, 함께 못 쓰는 인자·없는 인자·꼴 틀린 판은 둘 다 2 다. 깃발이 서면 엔진 오류여도 130 이다.
    #[test]
    fn both_places_parse_alike_and_interrupt_wins() {
        let same = |args: &[&str], expected: EngineUpdateOptions| assert_eq!(options(args), Ok((expected.clone(), expected)), "{args:?}");
        same(&[], EngineUpdateOptions::default());
        same(&["--dry-run", "--changes"], EngineUpdateOptions { dry_run: true, changes: true, ..Default::default() });
        same(&["--to", "v2.0.0"], EngineUpdateOptions { source: Some(UpdateSource::Tag("v2.0.0".into())), ..Default::default() });
        same(&["--from", "../up", "--dry-run"], EngineUpdateOptions { source: Some(UpdateSource::Checkout("../up".into())), dry_run: true, ..Default::default() });
        same(&["--finish", "--dry-run"], EngineUpdateOptions { finish: true, dry_run: true, ..Default::default() });
        same(&["--check"], EngineUpdateOptions { check: Some(CheckForm::Line), ..Default::default() });
        same(&["--check", "--json"], EngineUpdateOptions { check: Some(CheckForm::Json), ..Default::default() });
        same(&["--json", "--check"], EngineUpdateOptions { check: Some(CheckForm::Json), ..Default::default() });
        same(&["--v1-dirty", "x"], EngineUpdateOptions { v1_dirty: Some("x".into()), ..Default::default() });
        for bad in [
            &["--to", "2.0.0"][..],
            &["--to", "v2.0"],
            &["--to", "v2.0.0", "--from", "x"],
            &["--to", "v2.0.0", "--finish"],
            &["--from", "x", "--finish"],
            &["--finish", "--changes"],
            &["--to", "v2.0.0", "--changes"],
            &["--from", "x", "--changes"],
            &["--target", "x"],
            &["--into", "x"],
            &["--all-targets"],
            &["--paths", "x"],
            &["--count-only"],
            &["--log"],
            &["--json"],
            &["--dry-run", "--json"],
            &["--json", "--dry-run"],
            &["--check", "--dry-run"],
            &["--check", "--json", "--dry-run"],
            &["--check", "--to", "v2.0.0"],
            &["--check", "--from", "x"],
            &["--check", "--finish"],
            &["--check", "--changes"],
            &["--to", "v2.0.0", "--json"],
            &["--from", "x", "--json"],
            &["--finish", "--json"],
            &["--changes", "--json"],
            &["--v1-dirty"],
            &["--v1-dirty", "x", "--dry-run"],
            &["--v1-dirty", "x", "--changes"],
            &["--v1-dirty", "x", "--to", "v2.0.0"],
            &["--v1-dirty", "x", "--from", "y"],
            &["--v1-dirty", "x", "--finish"],
            &["--v1-dirty", "x", "--check"],
            &["--v1-dirty", "x", "--check", "--json"],
        ] {
            assert_eq!(options(bad), Err((2, 2)), "{bad:?}");
        }
        let home = TestHome::new();
        let git = ScriptedGit::new();
        let ctx = home.ctx(&git);
        let error = PmError::Engine(EngineError::new("OS 오류", "x"));
        assert_eq!(finish(ctx.out, Err(error), true).unwrap(), Exit::Interrupted);
        assert_eq!(finish(ctx.out, Ok(Exit::Rejected), true).unwrap(), Exit::Interrupted);
        assert_eq!(finish(ctx.out, Ok(Exit::Success), false).unwrap(), Exit::Success);
        assert_eq!(home.take().1, "[엔진 오류] OS 오류: x\n");
        let help = update_command().render_long_help().to_string();
        assert!(help.contains("--finish") && !help.contains("v1-dirty"), "{help}");
    }
}
