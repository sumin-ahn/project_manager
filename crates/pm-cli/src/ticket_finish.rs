//! `pm finish` — 묶음 종결 명령의 인자와 진입 (Python `cli/ticket_finish.py` 의 `build_parser`·`main`·`_guard_worktree_wrong_repo`,
//! 복구 문과 옛 인자 빼고).
//!
//! 차례: 인자 순수 검사(대상 하나, `--task` 있음, `--cluster` 의 `C-` 꼴 — 실패는 clap 꼴 종료 2) → Ctrl+C 처리기 → 틀린 저장소
//! 가드 → task 이름 검사 → 티켓이면 그 묶음으로 → 종결. 처리기를 건 뒤의 종료 코드는 `cluster_close::settle` 한 자리가 정한다.
//! Python 판과 다르게 가는 곳: `--section`·복구 인자·`--repo`/`--slot`·`--no-pytest` 는 모르는 인자(D1), 순수 검사가 가드보다
//! 먼저이고 글은 clap 꼴(D14), 도움말은 clap 꼴(D15), `C-` 꼴이 아닌 묶음 ID 는 종료 2(D8), 빈 `--task ""` 는 task 이름 판정에서
//! `[중단] 부적합 task 명 ''` 로 종료 1(D16, Python 은 빈 값을 옮기지 않은 복구 문 갈래로 보낸다).

use crate::cli::{flag, value};
use crate::cluster_close::{run_close, settle, CloseRequest};
use crate::dispatch::path_failure;
use clap::error::ErrorKind;
use clap::{ArgMatches, Command};
use pm_core::areas_rules::registered_repos;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::identity_args::validate_task_name;
use pm_core::platform::Os;
use pm_infra::ctx::Ctx;
use pm_infra::delegate_records::is_valid_cluster_id;
use pm_infra::finish_store::ticket_cluster_record;
use pm_infra::paths::{display, pm_home_worktree_wrong_repo};
use pm_infra::process::InterruptGuard;
use pm_infra::stores::areas_rows;
use pm_pycompat::pyfmt::py_repr_str;

/// 하위 명령 이름.
pub const FINISH_COMMAND: &str = "finish";
/// 처리기 걸기 실패의 엔진 오류 종류(R4-05 E5).
const OS_ERROR_TYPE: &str = "OSError";
const TARGET_COUNT_ERROR: &str =
    "완료 기록 대상은 하나다 — ticket ID 를 주거나 `--cluster <ticket-group>` 으로 묶음을 종결하라(둘 다 지정하거나 둘 다 생략할 수 없다).";
const TASK_REQUIRED_ERROR: &str = "정상 종결은 --task <task> 가 필요하다 — 종결의 정체성(log 머리말·소유 대조)은 task 하나다. `ticket_finish.py --cluster C-<ticket-group> --task <task>` 로 다시 실행하라.";
/// `rounds resolve` 와 같은 묶음 ID 꼴 거절 글(PM 판단 6).
const CLUSTER_ID_FORM: &str = "--cluster는 board 묶음 기록 id 형식이어야 합니다";

/// 종결 대상 — 티켓 하나(그 묶음으로 해소) 또는 묶음 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishTarget {
    Ticket(String),
    Cluster(String),
}

/// 순수 검사(대상 하나, `--task` 있음, 묶음 ID 꼴)를 거친 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishArgs {
    pub target: FinishTarget,
    pub task: String,
    pub dry_run: bool,
}

/// `build_parser` 가운데 정상 종결 몫 — 위치 인자 하나와 `--cluster`·`--task`·`--dry-run`.
pub fn finish_command() -> Command {
    Command::new(FINISH_COMMAND)
        .about("ticket 완료 시 PM 기록 자동화 헬퍼 (v1 축소판).")
        .arg(value("ticket_id").value_name("T-NNNN").help("완료 기록할 ticket ID (묶음 종결은 `--cluster`)"))
        .arg(value("cluster").long("cluster").value_name("C-<ticket-group>").help(
            "묶음 종결(close) — 기계 확인·리뷰 집계 티켓 처분·티켓별 완료 기록·커밋·재배치·머지·board 기록을 고정 순서로 실행한다. 실패 지점에서 멈추고, 다시 실행하면 끝난 단계는 건너뛴다(재실행이 곧 재개).",
        ))
        .arg(value("task").long("task").value_name("이름").help(
            "task 이름 — 작업 단위 정체성 기준이며 정체성 해소 체인 전반이 소비한다. 포맷 자유(prefix 아님)·`<등록 repo>_<N>` 예약 패턴은 거부. repo/slot과의 조합 허용 여부는 소비 도구 계약을 따른다. pm_bootstrap/pm_handoff에서는 task 단독만 허용하고 보유 슬롯 집합을 자동 해소한다.",
        ))
        .arg(flag("dry_run", "dry-run").help("편집·board·git 없이 무엇을 바꿀지만 출력한다. 묶음 검증 명령은 실제로 실행한다."))
}

/// 해석 뒤 순수 검사의 실패 — clap 꼴 오류(종료 2).
fn usage_error(kind: ErrorKind, message: &str) -> clap::Error {
    let mut root = crate::cli::command();
    root.build();
    let command = root.find_subcommand_mut(FINISH_COMMAND).expect("뿌리에 finish 하위 명령이 있다");
    command.error(kind, message)
}

/// 순수 검사 — 대상 하나 → `--task` 있음 → 묶음 ID 꼴(`--cluster` 일 때).
pub fn parse_finish(matches: &ArgMatches) -> Result<FinishArgs, clap::Error> {
    let text = |id: &str| matches.get_one::<String>(id).cloned();
    let target = match (text("ticket_id"), text("cluster")) {
        (Some(ticket), None) => FinishTarget::Ticket(ticket),
        (None, Some(cluster)) => FinishTarget::Cluster(cluster),
        _ => return Err(usage_error(ErrorKind::ArgumentConflict, TARGET_COUNT_ERROR)),
    };
    let Some(task) = text("task") else { return Err(usage_error(ErrorKind::MissingRequiredArgument, TASK_REQUIRED_ERROR)) };
    if let FinishTarget::Cluster(cluster) = &target {
        if !is_valid_cluster_id(cluster) {
            return Err(usage_error(ErrorKind::ValueValidation, CLUSTER_ID_FORM));
        }
    }
    Ok(FinishArgs { target, task, dry_run: matches.get_flag("dry_run") })
}

/// 처리기를 건 뒤 가드·task 이름·묶음 해소를 거쳐 종결한다. 종료 코드는 `settle` 한 자리가 정한다.
pub fn run_finish(ctx: &Ctx, args: &FinishArgs) -> Result<Exit, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new(OS_ERROR_TYPE, error.to_string()))?;
    let interrupted = || guard.interrupted();
    settle(ctx, finish_after_handler(ctx, args, &interrupted), &interrupted)
}

fn finish_after_handler(ctx: &Ctx, args: &FinishArgs, interrupted: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    if guard_worktree_wrong_repo(ctx)? {
        return Ok(Exit::Rejected);
    }
    let registered: Vec<String> = registered_repos(&areas_rows(&ctx.home)?).into_iter().collect();
    if let Err(invalid) = validate_task_name(&args.task, &registered, Os::CURRENT) {
        ctx.out.err_line(&format!(
            "\n[중단] 부적합 task 명 {} — {} (`--task` 는 안전한 단일 이름이어야 하고 슬롯 예약패턴 `<repo>_<N>`은 쓸 수 없다).",
            py_repr_str(&args.task),
            invalid.reason
        ));
        return Ok(Exit::Rejected);
    }
    // 완료 기록 단위는 묶음 하나다 — 티켓 하나를 준 호출도 그 티켓의 묶음(없으면 크기 1 `C-<티켓>`)으로 같은 종결을 탄다.
    let cluster = match &args.target {
        FinishTarget::Cluster(cluster) => cluster.clone(),
        FinishTarget::Ticket(ticket) => ticket_cluster_record(&ctx.home, ticket, ctx.out)?.0,
    };
    let request = CloseRequest { cluster: &cluster, task: &args.task, dry_run: args.dry_run };
    run_close(ctx, &request, interrupted)
}

/// `_guard_worktree_wrong_repo(home)` — 홈 뿌리가 다른 PM 홈의 작업 폴더면 안내 세 줄을 쓰고 참.
fn guard_worktree_wrong_repo(ctx: &Ctx) -> Result<bool, PmError> {
    let Some(pm_home) = pm_home_worktree_wrong_repo(&ctx.home).map_err(path_failure)? else { return Ok(false) };
    ctx.out.err_line(&format!(
        "[중단] `ticket_finish` 를 worktree(코드 전용) 트리에서 실행했습니다 — 완료 기록(log·board·git)는 PM 홈이 소유합니다. 이대로면 이 worktree 에 stray log/티켓을 잘못 만듭니다.\n  → PM 홈에서 실행하세요:  cd {}\n  (현재 대상 저장소: {})",
        display(&pm_home),
        display(&ctx.home.root)
    ));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, PmCommand};
    use std::ffi::OsString;

    fn run(args: &[&str]) -> Result<FinishArgs, clap::Error> {
        let argv: Vec<OsString> = ["pm", "finish"].iter().chain(args).map(OsString::from).collect();
        match parse(argv)?.command {
            PmCommand::Finish(args) => Ok(args),
            _ => panic!("finish 갈래가 아니다"),
        }
    }

    fn rejected(args: &[&str]) -> clap::Error {
        run(args).expect_err(&format!("{args:?} 는 거절돼야 한다"))
    }

    /// Python `cli_takes_exactly_one_close_target`: 대상 둘·없음은 같은 글로 종료 2.
    #[test]
    fn cli_takes_exactly_one_close_target() {
        for args in [&["T-0007", "--cluster", "C-rc", "--task", "t1"][..], &["--task", "t1"][..]] {
            let error = rejected(args);
            assert_eq!(error.exit_code(), 2);
            assert!(error.render().to_string().contains(TARGET_COUNT_ERROR), "{}", error.render());
        }
        assert_eq!(
            run(&["T-0007", "--task", "t1"]).unwrap(),
            FinishArgs { target: FinishTarget::Ticket("T-0007".into()), task: "t1".into(), dry_run: false }
        );
        assert_eq!(
            run(&["--cluster", "C-rc", "--task", "t1", "--dry-run"]).unwrap(),
            FinishArgs { target: FinishTarget::Cluster("C-rc".into()), task: "t1".into(), dry_run: true }
        );
    }

    /// `--task` 없음은 쓰기 전 종료 2(Python `t0962_finish_without_task_stops_before_writes` 의 인자 몫).
    #[test]
    fn missing_task_is_a_usage_error() {
        let error = rejected(&["--cluster", "C-rc"]);
        assert_eq!(error.exit_code(), 2);
        assert!(error.render().to_string().contains(TASK_REQUIRED_ERROR), "{}", error.render());
    }

    /// 접두 없는 묶음 이름은 `rounds resolve` 와 같은 글로 종료 2(D8). 티켓 꼴의 묶음은 그 티켓의 크기 1 묶음 ID 다.
    #[test]
    fn cluster_must_be_a_record_id() {
        for bad in ["rc", "c-rc", "C-", "C-rc/x"] {
            let error = rejected(&["--cluster", bad, "--task", "t1"]);
            assert_eq!(error.exit_code(), 2, "{bad}");
            assert!(error.render().to_string().contains(CLUSTER_ID_FORM), "{bad}: {}", error.render());
        }
        assert!(run(&["--cluster", "C-T-0007", "--task", "t1"]).is_ok());
    }

    /// Python `main_rejects_no_pytest`·`t0962_finish_takes_repo_slot_only_for_reconcile` 와 옮기지 않는 인자 전부(D1): 모르는 인자로
    /// 종료 2.
    #[test]
    fn retired_and_recovery_arguments_are_unknown() {
        for extra in [
            &["--no-pytest"][..],
            &["--section", "x"][..],
            &["--reconcile-integrated"][..],
            &["--integrated-rev", "T-0007=abc"][..],
            &["--legacy-base-rev", "T-0007=abc"][..],
            &["--user-ack", "C-rc"][..],
            &["--repo", "code"][..],
            &["--slot", "1"][..],
            &["--bogus"][..],
        ] {
            let mut args = vec!["--cluster", "C-rc", "--task", "t1"];
            args.extend(extra);
            let error = rejected(&args);
            assert_eq!((error.kind(), error.exit_code()), (ErrorKind::UnknownArgument, 2), "{extra:?}");
        }
    }

    /// 뿌리의 줄임 인자 해석 — `--dry` 는 `--dry-run`, `--clu` 는 `--cluster`.
    #[test]
    fn long_arguments_may_be_abbreviated() {
        let args = run(&["--clu", "C-rc", "--task", "t1", "--dry"]).unwrap();
        assert_eq!((args.target, args.dry_run), (FinishTarget::Cluster("C-rc".into()), true));
    }

    /// Python `dry_run_help_says_the_verify_command_runs`: 도움말이 dry-run 에서도 검증 명령이 돈다고 적는다(종료 0, 표준 출력).
    #[test]
    fn dry_run_help_says_the_verify_command_runs() {
        let error = rejected(&["--help"]);
        assert_eq!(error.exit_code(), 0);
        let help = error.render().to_string();
        assert!(help.contains("묶음 검증 명령은 실제로 실행한다"), "{help}");
        assert!(help.contains("--cluster <C-<ticket-group>>") && help.contains("--task <이름>"), "{help}");
    }
}
