//! `pm handoff` — 세션 종료 핸드오프의 인자와 정체성 해소 (Python `cli/handoff.py` 의 `build_parser`·`_main`·
//! `_resolve_implicit_handoff_identity`). 단계 0~7 은 `pm_infra::handoff::run_handoff` 가 한다.
//!
//! 차례: `--task` 가 없으면 R5-01 `resolve_snapshot_identity`(현재 폴더 → 대여 행 → 단일 활성 task) → 미해소면 `[중단]` 과 1 → 이름
//! 검사(부적합은 clap 꼴 해석 오류 2, 등록부 읽기 실패는 엔진 오류) → Ctrl+C 처리기 → 핸드오프. 도움말 글은 Python 의 인자 설명을
//! 옮기되 바이트를 맞추지 않는다(공통 규칙).

use crate::cli::{flag, value};
use clap::error::ErrorKind;
use clap::{ArgMatches, Command};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::identity_args::NO_WORK_FOLDER_FIX;
use pm_infra::ctx::Ctx;
use pm_infra::handoff::{run_handoff, AckReason, HandoffRequest, HandoffTask};
use pm_infra::process::InterruptGuard;
use pm_infra::session_identity::resolve_snapshot_identity;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};

/// 하위 명령 이름.
pub const HANDOFF_COMMAND: &str = "handoff";
/// `--ack-dirty` 의 공백뿐인 사유 거절 글(Python `parser.error` 글).
const BLANK_ACK_REASON: &str = "--ack-dirty 는 사유가 필수다 — 빈 사유로는 dirty-tree 통과 조건을 override 할 수 없다.";

/// `pm handoff` 인자.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffArgs {
    pub task: Option<String>,
    pub dry_run: bool,
    pub user_ack: Option<String>,
    pub ack_dirty: Option<String>,
    pub force_handoff: bool,
    pub auto_trigger: bool,
}

/// 공백뿐인 `--ack-dirty` 사유는 해석 오류다.
fn ack_reason_value(text: &str) -> Result<String, String> {
    if py_strip(text).is_empty() {
        return Err(BLANK_ACK_REASON.to_string());
    }
    Ok(text.to_string())
}

/// `build_parser` — 인자 여섯(값 셋, 깃발 셋), 위치 인자 없음.
pub fn handoff_command() -> Command {
    Command::new(HANDOFF_COMMAND)
        .about("PM 핸드오프 7단계 자동화 헬퍼.")
        .arg(value("task").long("task").value_name("이름").help(
            "핸드오프 대상 task 이름. 생략하면 cwd 작업 폴더 → 단일 활성 task 순으로 스스로 해소하고, 그래도 정할 수 없으면 중단한다(`<등록 repo>_<N>` 예약 패턴은 거부).",
        ))
        .arg(flag("dry_run", "dry-run").help("파일 편집 없이 변경 미리보기."))
        .arg(value("user_ack").long("user-ack").value_name("<task 이름>").help(
            "사용자가 명시 승인한 핸드오프 대상값(task 이름)에 정확히 연결되는 토큰. --dry-run 미리보기는 생략 가능.",
        ))
        .arg(value("ack_dirty").long("ack-dirty").value_name("사유").value_parser(ack_reason_value).help(
            "dirty-tree 통과 조건([0/7]) override — 남은 미커밋 변경을 두고 나가는 사유가 필수다(bare 플래그·빈 사유 거부). 사유는 단일행으로 평탄화돼 handoff entry 에 기록된다.",
        ))
        .arg(flag("force_handoff", "force-handoff").help(
            "보유 작업 폴더에 커밋 안 한 변경이 있을 때 사용자가 강제 핸드오프를 고른 경우 — 커밋 없이 핸드오프 기록만 하고 변경은 제자리에 둔다. entry 에 '커밋 안 한 변경 있음, 슬롯 유지: <slot>' 을 적는다.",
        ))
        .arg(flag("auto_trigger", "auto-trigger").help(
            "사용자가 핸드오프를 명시 지시한 호출부를 위한 호환 신호. dirty-tree 통과 조건을 차단 대신 loud 경고 + 사유 자동 기록으로 수준을 낮춘다. 독자 트리거·승인이 아니며 --user-ack 값 연결 계약을 우회하지 않는다.",
        ))
}

/// clap 해석 값.
pub fn parse_handoff(matches: &ArgMatches) -> HandoffArgs {
    let text = |id: &str| matches.get_one::<String>(id).cloned();
    HandoffArgs {
        task: text("task"),
        dry_run: matches.get_flag("dry_run"),
        user_ack: text("user_ack"),
        ack_dirty: text("ack_dirty"),
        force_handoff: matches.get_flag("force_handoff"),
        auto_trigger: matches.get_flag("auto_trigger"),
    }
}

/// 해석 뒤에 찾은 인자 오류를 clap 꼴(`error: …` 와 `For more information, try '--help'.`)로 표준 오류에 내고 종료 코드 2.
fn usage_error(ctx: &Ctx, message: &str) -> Exit {
    let mut root = crate::cli::command();
    root.build();
    let command = root.find_subcommand_mut(HANDOFF_COMMAND).expect("뿌리에 handoff 하위 명령이 있다");
    let rendered = command.error(ErrorKind::ValueValidation, message).render().to_string();
    for line in rendered.lines() {
        ctx.out.err_line(line);
    }
    Exit::UsageError
}

/// `_main` — 정체성 해소와 이름 검사 뒤 Ctrl+C 처리기를 걸고 핸드오프를 돌린다.
pub fn run_handoff_cmd(ctx: &Ctx, args: &HandoffArgs) -> Result<Exit, PmError> {
    let name = match &args.task {
        Some(task) => task.clone(),
        None => {
            let (task, source) = resolve_snapshot_identity(&ctx.home, ctx.cwd)?;
            let Some(task) = task else {
                ctx.out.err_line(&format!(
                    "[중단] 핸드오프 대상 task 미해소 ({}) — 이 cwd 를 가진 작업 폴더가 없고 활성 task 도 하나가 아니다. `--task <task>` 으로 \
명시하라. {NO_WORK_FOLDER_FIX}",
                    source.as_str()
                ));
                return Ok(Exit::Rejected);
            };
            ctx.out.line(&format!("[pm_handoff] 정체성 자동 해소: task={task} ({}; pm_log 공유 체인)", source.as_str()));
            task
        }
    };
    let task = match HandoffTask::validate(&ctx.home, &name)? {
        Ok(task) => task,
        Err(invalid) => {
            return Ok(usage_error(
                ctx,
                &format!(
                    "--task 이름 {} 이(가) 부적합 — {}. 안전한 단일 이름(공백·괄호·path 문자·슬롯 예약패턴 `<repo>_<N>` 불가)이어야 한다.",
                    py_repr_str(&name),
                    invalid.reason
                ),
            ))
        }
    };
    let request = HandoffRequest {
        task,
        dry_run: args.dry_run,
        user_ack: args.user_ack.clone(),
        ack_dirty: args.ack_dirty.as_deref().and_then(AckReason::new),
        force_handoff: args.force_handoff,
        auto_trigger: args.auto_trigger,
    };
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OSError", error.to_string()))?;
    run_handoff(ctx, &request, &|| guard.interrupted())
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_handoff_dirty_check.py` 의 인자 해석 시험 2함수(설계 18.2절).
    use super::*;

    fn parsed(args: &[&str]) -> HandoffArgs {
        let argv = std::iter::once("pm").chain(std::iter::once(HANDOFF_COMMAND)).chain(args.iter().copied());
        match crate::cli::parse(argv.map(std::ffi::OsString::from)).unwrap().command {
            crate::cli::PmCommand::Handoff(args) => args,
            _ => panic!("handoff 하위 명령이어야 한다"),
        }
    }

    /// `test_cli_force_handoff_flag_defaults_off_and_reaches_run` 바꿔 옮김 — clap 해석 값, 공백 사유는 해석 오류.
    #[test]
    fn cli_force_handoff_flag_defaults_off_and_reaches_run() {
        assert!(!parsed(&["--task", "t1"]).force_handoff);
        assert!(parsed(&["--task", "t1", "--force-handoff"]).force_handoff);
        let args = parsed(&["--task", "t1", "--ack-dirty", "사유\n둘째", "--user-ack", "t1", "--dry-run"]);
        assert_eq!(
            args,
            HandoffArgs {
                task: Some("t1".into()),
                dry_run: true,
                user_ack: Some("t1".into()),
                ack_dirty: Some("사유\n둘째".into()),
                force_handoff: false,
                auto_trigger: false,
            }
        );
        for blank in ["", " \n\t"] {
            let argv = ["pm", HANDOFF_COMMAND, "--ack-dirty", blank].map(std::ffi::OsString::from);
            let error = crate::cli::parse(argv).err().expect("공백 사유는 해석 오류");
            assert_eq!(error.exit_code(), 2);
            assert!(error.to_string().contains(BLANK_ACK_REASON), "{error}");
        }
    }

    /// `test_cli_auto_trigger_flag_defaults_off`.
    #[test]
    fn cli_auto_trigger_flag_defaults_off() {
        assert!(!parsed(&[]).auto_trigger);
        assert!(parsed(&["--auto-trigger"]).auto_trigger);
    }
}
