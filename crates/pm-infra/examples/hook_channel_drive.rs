//! Rust 판 위임 채널 훅 구동기 (Python 쪽은 진입 파일 `.project_manager/tools/delegate_channel_guard.py`, 출력이 같다. T-1145 설계 14장).
//!
//! 사용: hook_channel_drive [codex-hook | codex-subagent-observe | decide --role R --harness H [--tier T] [--cwd C]] --home <홈 뿌리>
//!
//! Python 진입 인자 꼴을 받는다(인자 없음은 Claude PreToolUse 훅). 표준 입력 바이트를 훅 입력으로 읽고(decide 는 읽지 않는다)
//! `delegate_channel_hook` 의 함수를 불러 응답 JSON 한 줄을 쓴다: Claude·SubagentStart 는 `, `·`: ` 구분자, Codex PreToolUse 와 decide
//! 는 `,`·`:` 구분자, 글자 그대로와 `\n` 하나. Claude 응답이 없으면 아무것도 쓰지 않는다. 엔진 오류는 표준 오류에
//! `[엔진 오류] <kind>: <detail>` 과 종료 1. 인자 오류 처리는 하지 않는다(대조 사례는 잘 짜인 인자만 넘긴다, 인자 해석은 R7-07).

use pm_core::exit::EngineError;
use pm_infra::clock::SystemClock;
use pm_infra::delegate_channel_hook::{claude_delegate_hook, codex_pretooluse, codex_subagent_start, decide_agent_input, read_hook_object};
use pm_infra::env::Env;
use pm_infra::paths::home_at;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

fn option(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|arg| arg == name).map(|at| args[at + 1].clone())
}

fn stdin_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes).expect("표준 입력 읽기");
    bytes
}

fn run(args: &[String]) -> Result<Option<(JValue, JsonLayout)>, EngineError> {
    let at = args.iter().position(|arg| arg == "--home").expect("--home 이 없다");
    let root = std::path::absolute(PathBuf::from(&args[at + 1])).expect("홈 절대경로");
    let mode: Vec<String> = args.iter().enumerate().filter(|(index, _)| *index != at && *index != at + 1).map(|(_, arg)| arg.clone()).collect();
    let home = home_at(&root, None, None)?;
    let env = Env::capture();
    match mode.first().map(String::as_str) {
        None => Ok(claude_delegate_hook(&home, &read_hook_object(&stdin_bytes())?, &env)?.map(|value| (value, JsonLayout::OneLine))),
        Some("codex-hook") => Ok(Some((codex_pretooluse(&home, &read_hook_object(&stdin_bytes())?, &env, &SystemClock)?, JsonLayout::Compact))),
        Some("codex-subagent-observe") => Ok(Some((codex_subagent_start(&home, &read_hook_object(&stdin_bytes())?, &SystemClock), JsonLayout::OneLine))),
        Some("decide") => {
            let role = option(&mode, "--role").expect("--role 이 없다");
            let harness = option(&mode, "--harness").expect("--harness 가 없다");
            let tier = option(&mode, "--tier");
            let cwd = option(&mode, "--cwd");
            let decision = decide_agent_input(&home, &role, &harness, tier.as_deref(), cwd.as_deref(), &env)?;
            Ok(Some((decision.to_json(), JsonLayout::Compact)))
        }
        Some(other) => panic!("모르는 모드: {other}"),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(Some((value, layout))) => {
            let mut out = std::io::stdout().lock();
            out.write_all(format!("{}\n", dumps(&value, layout)).as_bytes()).expect("표준 출력 쓰기");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(error) => {
            let mut err = std::io::stderr().lock();
            for line in error.lines() {
                writeln!(err, "{line}").expect("표준 오류 쓰기");
            }
            ExitCode::FAILURE
        }
    }
}
