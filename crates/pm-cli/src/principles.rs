//! `pm principles judge-recall` (Python `pm_principles.py judge-recall`).
//!
//! 홈은 뿌리 `--home` 또는 위로 찾기다(Python 의 `--root` 는 없다, PM 확인 3). 한 호출을 판정해 결과 JSON 한 줄을 기계 출력으로 내고,
//! 일치한 키가 있으면 그 세션의 seen 기록에 합친다. 일치가 없으면 `{"count": 0, "keys": [], "text": ""}` 다. `count` 하위 명령은
//! 옮기지 않는다(P1).

use crate::cli::{value, PmCommand};
use clap::{ArgMatches, Command};
use pm_core::exit::{Exit, PmError};
use pm_core::principle_rules::{recall_json, RecallOn};
use pm_infra::ctx::Ctx;
use pm_infra::ctx_hooks::recall_principles;

/// 최상위 명령 이름.
pub const PRINCIPLES_COMMAND: &str = "principles";
/// `--on` 이 받는 값(Python `ON_VALUES`).
const ON_VALUES: [&str; 4] = ["shell", "edit", "delegate", "prompt"];
/// `--session` 기본값.
const DEFAULT_SESSION: &str = "unknown";

/// `pm principles judge-recall` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgeRecallArgs {
    pub on: RecallOn,
    pub text: String,
    pub session: String,
}

/// `pm principles …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrinciplesCommand {
    JudgeRecall(JudgeRecallArgs),
}

pub fn principles_command() -> Command {
    Command::new(PRINCIPLES_COMMAND)
        .about("판단 원칙 레지스트리 — recall 판정")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(
            Command::new("judge-recall")
                .about("한 호출을 판정하고 marker 를 갱신한다.")
                .arg(value("on").long("on").value_parser(ON_VALUES).required(true))
                .arg(value("text").long("text").default_value(""))
                .arg(value("session").long("session").default_value(DEFAULT_SESSION)),
        )
}

pub fn parse_principles(matches: &ArgMatches) -> PmCommand {
    let (name, m) = matches.subcommand().expect("principles 의 하위 명령은 필수");
    let text = |key: &str| m.get_one::<String>(key).cloned().expect("기본값이 있다");
    PmCommand::Principles(match name {
        "judge-recall" => PrinciplesCommand::JudgeRecall(JudgeRecallArgs {
            on: text("on").parse().expect("해석이 고른 값만 받는다"),
            text: text("text"),
            session: text("session"),
        }),
        other => unreachable!("정의하지 않은 principles 하위 명령: {other}"),
    })
}

pub fn run_principles(ctx: &Ctx, command: &PrinciplesCommand) -> Result<Exit, PmError> {
    match command {
        PrinciplesCommand::JudgeRecall(args) => {
            let result = recall_principles(&ctx.home, &args.session, args.on, &args.text, true)?;
            ctx.out.machine_line(&recall_json(result.as_ref()));
            Ok(Exit::Success)
        }
    }
}
