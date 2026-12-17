//! `pm additional-reviewer` 인자 해석과 진입 (Python `cli/additional_reviewer.build_arg_parser`·`additional_reviewer.py`).
//!
//! 인자 열넷. 폐지된 `--ack-rounds` 는 두지 않아 모르는 인자(종료 2)다(D1). 시간 값은 R4-05 `normalize_timeout_text` 로 읽고 실패는
//! 해석 오류(종료 2)다. 해석 오류·도움말 글은 Python 과 맞추지 않는다(공통 규칙). 진입은 Ctrl+C 처리기를 한 번 걸고 실행 자원을 만들어
//! pm-infra 흐름에 넘긴다. 엔진 저장소는 찾은 홈이다(Python 의 설치 깊이 상수는 옮기지 않았다, C2).

use crate::cli::{flag, value};
use clap::{Arg, ArgMatches, Command};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::harness::delegate_run::{RealLaunchers, Runtime};
use pm_infra::harness::watchdog::normalize_timeout_text;
use pm_infra::process::{InterruptGuard, SystemClock};
use pm_infra::reviewer_command::{additional_reviewer, AdditionalReviewArgs, DEFAULT_BASE};
use std::path::PathBuf;
use std::sync::Arc;

/// 이 명령의 이름.
pub const ADDITIONAL_REVIEWER_COMMAND: &str = "additional-reviewer";
const ABOUT: &str = "추가 리뷰어 래퍼 — 추가 리뷰어 하네스 어댑터 CLI";
/// 시간 값 해석 실패 글(Python `_timeout_seconds_arg`).
const TIMEOUT_VALUE_ERROR: &str = "유한한 정수 초(최소 1)여야 합니다";
const OS_ERROR_TYPE: &str = "OSError";

fn timeout_value(raw: &str) -> Result<u64, String> {
    normalize_timeout_text(raw).ok_or_else(|| TIMEOUT_VALUE_ERROR.to_string())
}

fn opt(id: &'static str, long: &'static str, value_name: &'static str) -> Arg {
    value(id).long(long).value_name(value_name)
}

/// `pm additional-reviewer` 명령(인자 열넷).
pub fn additional_reviewer_command() -> Command {
    Command::new(ADDITIONAL_REVIEWER_COMMAND)
        .about(ABOUT)
        .infer_long_args(true)
        .args_override_self(true)
        .arg(opt("base", "base", "REF").default_value(DEFAULT_BASE).help("git diff 기준 ref (기본: HEAD)"))
        .arg(opt("paths", "paths", "PATH").num_args(1..).help("검토 대상 경로 (기본: local.conf additional_reviewer.paths)"))
        .arg(opt("ticket", "ticket", "T-NNNN").help("ticket ID — touches 로 검토 경로 결정, 리뷰 집계 티켓 자동 유도"))
        .arg(opt("review_ticket", "review-ticket", "T-NNNN").help("리뷰 집계 티켓(라운드 기록 키)"))
        .arg(flag("no_review_ticket", "no-review-ticket").help("리뷰 집계 opt-out(라운드 기록·예산 집계 없이 실행)"))
        .arg(flag("reset_session_budget", "reset-session-budget").help("세션 호출 예산 재개(리뷰 집계 티켓 지정 필수)"))
        .arg(flag("rounds_report", "rounds-report").help("라운드 기록 조회(호출 없음)"))
        .arg(opt("resolve_review", "resolve-review", "T-NNNN").help("리뷰 집계 티켓 처분 선언(호출 없음, --pm-verified 필수)"))
        .arg(flag("pm_verified", "pm-verified").help("--resolve-review 처분: PM 판정 범위의 기계 확인 증거로 해소"))
        .arg(flag("dry_run", "dry-run").help("좌표·프롬프트만 출력, 리뷰어를 부르지 않음"))
        .arg(opt("output_dir", "output-dir", "DIR").value_parser(clap::value_parser!(PathBuf)).help("리뷰 원문 저장 디렉터리"))
        .arg(opt("timeout", "timeout", "SEC").value_parser(timeout_value).help("리뷰어 실행 벽시계 백스톱(초)"))
        .arg(opt("idle_timeout", "idle-timeout", "SEC").value_parser(timeout_value).help("무진행 상한(초)"))
        .arg(opt("adr", "adr", "ADR-NNNN").num_args(1..).help("관련 ADR 목록(프롬프트에 포함)"))
}

fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

fn many(matches: &ArgMatches, id: &str) -> Option<Vec<String>> {
    matches.get_many::<String>(id).map(|values| values.cloned().collect())
}

/// 해석 결과. `--output-dir` 의 상대 경로는 진입이 작업 폴더 기준으로 푼다.
pub fn parse_additional_reviewer(matches: &ArgMatches) -> AdditionalReviewArgs {
    AdditionalReviewArgs {
        base: text(matches, "base").unwrap_or_else(|| DEFAULT_BASE.to_string()),
        paths: many(matches, "paths"),
        ticket: text(matches, "ticket"),
        review_ticket: text(matches, "review_ticket"),
        no_review_ticket: matches.get_flag("no_review_ticket"),
        reset_session_budget: matches.get_flag("reset_session_budget"),
        rounds_report: matches.get_flag("rounds_report"),
        resolve_review: text(matches, "resolve_review"),
        pm_verified: matches.get_flag("pm_verified"),
        dry_run: matches.get_flag("dry_run"),
        output_dir: matches.get_one::<PathBuf>("output_dir").cloned(),
        timeout: matches.get_one::<u64>("timeout").copied(),
        idle_timeout: matches.get_one::<u64>("idle_timeout").copied(),
        adr: many(matches, "adr"),
    }
}

/// `pm additional-reviewer …` 실행 — 처리기를 한 번 걸고(모든 git·자식 앞) 실행 자원을 만들어 흐름을 부른다.
pub fn cmd_additional_reviewer(ctx: &Ctx, args: &AdditionalReviewArgs) -> Result<Exit, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new(OS_ERROR_TYPE, error.to_string()))?;
    let mut resolved = args.clone();
    resolved.output_dir = args.output_dir.as_ref().map(|dir| if dir.is_absolute() { dir.clone() } else { ctx.cwd.join(dir) });
    let pathext = ctx.env.get("PATHEXT")?.map(str::to_string);
    let launchers = RealLaunchers { pathext: pathext.as_deref(), base: ctx.cwd, clock: Arc::new(SystemClock) };
    let out = ctx.out;
    let mut log = |line: &str| out.err_line(line);
    let mut rt = Runtime { launchers: &launchers, clock: &SystemClock, interrupt: Some(&guard), log: &mut log };
    additional_reviewer(ctx, &resolved, &mut rt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, PmCommand};
    use std::ffi::OsString;

    fn run(extra: &[&str]) -> Result<AdditionalReviewArgs, clap::Error> {
        let mut argv: Vec<OsString> = ["pm", ADDITIONAL_REVIEWER_COMMAND].iter().map(OsString::from).collect();
        argv.extend(extra.iter().map(OsString::from));
        match parse(argv)?.command {
            PmCommand::AdditionalReviewer(args) => Ok(args),
            _ => panic!("additional-reviewer 가 아님"),
        }
    }

    fn usage_error(extra: &[&str]) -> String {
        let error = run(extra).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{extra:?}");
        error.render().to_string()
    }

    /// 인자표 기본값과 받은 값(Python `test_reviewer_flags_accept_the_new_names`).
    #[test]
    fn reviewer_flags_accept_the_new_names() {
        assert_eq!(run(&[]).unwrap(), AdditionalReviewArgs { base: "HEAD".into(), ..AdditionalReviewArgs::default() });
        let args = run(&[
            "--base", "main", "--paths", "a", "b", "--ticket", "T-0001", "--review-ticket", "T-0002", "--no-review-ticket", "--reset-session-budget",
            "--rounds-report", "--resolve-review", "T-0003", "--pm-verified", "--dry-run", "--output-dir", "o", "--timeout", "30", "--idle-timeout",
            "5.0", "--adr", "ADR-0001", "ADR-0002",
        ])
        .unwrap();
        assert_eq!(args.paths, Some(vec!["a".to_string(), "b".to_string()]));
        assert_eq!((args.timeout, args.idle_timeout), (Some(30), Some(5)));
        assert_eq!(args.output_dir, Some(PathBuf::from("o")));
        assert!(args.no_review_ticket && args.reset_session_budget && args.rounds_report && args.pm_verified && args.dry_run);
        assert_eq!(args.adr.unwrap().len(), 2);
        assert_eq!(run(&["--ticket", "T-1", "--ticket", "T-2"]).unwrap().ticket.as_deref(), Some("T-2"), "같은 인자를 두 번 주면 뒤 값");
        assert_eq!(run(&["--rounds", "--review", "T-1"]).unwrap().review_ticket.as_deref(), Some("T-1"), "줄임말");
    }

    /// D1·S9 — `--ack-rounds` 는 모르는 인자(종료 2). 없앤 `--confirm-fix`·`--into` 도 같다(Python
    /// `test_removed_confirm_fix_flag_is_rejected_without_side_effects`·`test_resolve_review_parser_rejects_removed_into_option`).
    #[test]
    fn removed_flags_are_unknown_arguments() {
        for (removed, name) in [(&["--ack-rounds"][..], "--ack-rounds"), (&["--confirm-fix", "X-001"], "--confirm-fix"), (&["--resolve-review", "T-1", "--into", "T-2"], "--into")] {
            let text = usage_error(removed);
            assert!(text.starts_with("error: ") && text.contains(name), "{text}");
        }
        assert!(usage_error(&["--paths"]).starts_with("error: "), "빈 --paths");
        assert!(usage_error(&["--ticket"]).starts_with("error: "), "값 빠짐");
    }

    /// 시간 값(Python `test_additional_reviewer_cli_rejects_nonfinite_or_fractional_idle`(5)·`test_additional_reviewer_cli_rejects_nonpositive_idle_timeout`).
    #[test]
    fn timeout_values_are_finite_whole_seconds_of_at_least_one() {
        for bad in ["0", "-1", "1.5", "nan", "inf", "x"] {
            for flag in ["--timeout", "--idle-timeout"] {
                let text = usage_error(&[flag, bad]);
                assert!(text.contains(TIMEOUT_VALUE_ERROR), "{flag} {bad}: {text}");
            }
        }
        assert_eq!(run(&["--idle-timeout", "7"]).unwrap().idle_timeout, Some(7));
    }
}
