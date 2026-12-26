//! `pm delegate` 인자 해석 (Python `cli/delegate_cmd.build_arg_parser`·`_validate_args`).
//!
//! 평면 실행 인자는 `delegate` 명령에 바로 둔다. 하위 명령(R4-10)은 `.subcommand(…)` 로 더하고, 하위 명령이 오면 평면 필수 인자를
//! 요구하지 않으며 둘을 섞으면 clap 오류다. 검사 글은 Python `parser.error` 글 그대로이고 clap 오류 꼴(종료 2)로 낸다. 파일 시스템을
//! 읽는 검사(실경로, 뿌리)는 실행 본체 첫 단계에 있다.

use crate::cli::{flag, value};
use clap::error::ErrorKind;
use clap::{Arg, ArgMatches, Command};
use pm_core::conf_schema::TIERED_ROLES;
use pm_core::delegate_model_rules::TIER_CHOICES;
use pm_core::delegate_run_rules::{RUN_HARNESSES, RUN_ROLES};
use pm_core::review::INTERNAL_REVIEW_ROLE;
use pm_core::cluster_rules::is_valid_cluster_id;
use pm_pycompat::pyfmt::py_strip;
use std::path::PathBuf;

/// 이 명령의 이름.
pub const DELEGATE_COMMAND: &str = "delegate";

/// `pm delegate …` 해석 결과 — 평면 실행 또는 하위 명령(R4-10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegateCommand {
    Run(RunArgs),
    Sub(crate::delegate_sub_cli::DelegateSub),
}

/// 평면 실행 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunArgs {
    pub role: String,
    pub prompt_file: Option<PathBuf>,
    pub cwd: PathBuf,
    pub tier: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub timeout: Option<u64>,
    pub output_dir: Option<PathBuf>,
    pub ticket: Option<String>,
    pub cluster: Option<String>,
    pub focus: Option<PathBuf>,
    pub resume_from: Option<String>,
    pub fresh: Option<String>,
    pub attach_raw: Option<String>,
    pub dry_run: bool,
}

fn opt(id: &'static str, long: &'static str, value_name: &'static str) -> Arg {
    value(id).long(long).value_name(value_name)
}

/// `--help` 머리 줄(Python `description`).
const ABOUT: &str = "역할 위임 채널 (마스터 스위치 delegate.enabled·기본 ON·채널 무관)";
/// `--help` 꼬리 글(Python `epilog`).
const AFTER_HELP: &str = "local.conf loud 대체 하네스·모델 예시(엔진 기본값 아님):
  delegate.developer.fallback.harness=claude
  delegate.developer.fallback.model=opus
hard 티어는 delegate.developer.hard.fallback.* 처럼 별도 완전 세트를 설정합니다.
대체 동작은 인프라 실패(스폰 실패·타임아웃·opencode 첫-이벤트 stall·한도/인증)에만 1회 —
정상 완료 판정(반려·must-fix)은 대상이 아니고, --harness/--model 완전지정 실행이나
대체 하네스·모델이 primary 와 같으면 loud 로 건너뜁니다. 대체 동작이 일어나면 최악 소요는
primary·대체 하네스 각 예산의 합입니다 — codex/claude 는 timeout, opencode 는 첫-이벤트
워치독 재시도분(retries×창)이 더 붙습니다. --dry-run 이 실수치를 표시합니다(두 번째 대체 동작 없음).
실패 분류 커버리지: codex 실근거와 claude 2.1.220 실측/바이너리 enum,
opencode 2.3.0 provider passthrough 실측·Anthropic API enum을 편입했습니다.
opencode 무진단 연결/fetch 침묵은 첫 이벤트 시간 제한(stall)이 맡으며 그 밖은 fail-loud입니다.";

/// `pm delegate` 명령(평면 인자 열여섯). 인자 설명은 Python `build_arg_parser` 의 help 글이다.
pub fn delegate_command() -> Command {
    Command::new(DELEGATE_COMMAND)
        .about(ABOUT)
        .after_help(AFTER_HELP)
        .disable_help_subcommand(true)
        .args_conflicts_with_subcommands(true)
        .subcommand_negates_reqs(true)
        .arg(opt("role", "role", "ROLE").help("위임 역할(권한 기준 자동 매핑)").required(true).value_parser(RUN_ROLES))
        .arg(opt("prompt_file", "prompt-file", "PATH").help("PM 이 만든 task 프롬프트 파일(자족·repo 경계 안). code-reviewer 묶음 리뷰는 엔진이 프롬프트를 조립하므로 주지 않는다").value_parser(clap::value_parser!(PathBuf)))
        .arg(opt("cwd", "cwd", "ABSPATH").help("위임 대상 작업공간(절대경로·모든 역할 필수)").required(true).value_parser(clap::value_parser!(PathBuf)))
        .arg(opt("tier", "tier", "TIER").help("developer 2티어(normal/hard·비-개발 역할 지정 시 usage error)").value_parser(TIER_CHOICES))
        .arg(opt("harness", "harness", "HARNESS").help("CLI override(--model 동반 필수·원자 tuple)").value_parser(RUN_HARNESSES))
        .arg(opt("model", "model", "PROFILE").help("CLI override(--harness 동반 필수)"))
        .arg(opt("reasoning", "reasoning", "VAL").help("reasoning override(--harness/--model 동반 시만·드라이버별 허용값)"))
        .arg(opt("timeout", "timeout", "SEC").help("위임 turn 벽시계 백스톱(초·기본은 하네스 프로필: 클라우드 하네스(codex/claude) 3600 · 로컬 GPU 하네스(opencode) 14400). 주 판정은 무진행이며 배포별 조정은 local.conf harness.<name>.wall_timeout/.idle_timeout").value_parser(clap::value_parser!(u64)))
        .arg(opt("output_dir", "output-dir", "DIR").help("raw 출력을 적어 둘 디렉터리(기본 .project_manager/.local/delegate)").value_parser(clap::value_parser!(PathBuf)))
        .arg(opt("ticket", "ticket", "T-NNNN").help("위임 대상 ticket — touches 로 범위 밖 변경을 경고 판정(생략 시 허용 경로 0·차단 아님 · code-reviewer 는 --cluster 를 쓴다)"))
        .arg(opt("cluster", "cluster", "C-<ticket-group>").help("리뷰 단위 = 묶음(code-reviewer 필수·전용). 리뷰 트리 검사·프롬프트 조립·run-dir 1/라운드 파일 N 예약을 엔진이 하고 실행 뒤 돌려받는다"))
        .arg(opt("focus", "focus", "PATH").help("PM 검토 중점 문단 파일(--cluster 전용) — 조립 프롬프트에 그대로 실린다").value_parser(clap::value_parser!(PathBuf)))
        .arg(opt("resume_from", "resume-from", "T-NNNN|RECORD-ID").help("직전 위임 세션을 이어받아 차이만 보낸다(캐시 단가 재적재·도구 재읽기 0). 티켓 표기면 그 티켓·같은 역할의 성공 마감 레코드 중 started_at 최신 1건, 아니면 raw 출력 기록 항목 id 정확일치. 후보가 raw 출력 기록 완료 보존 창 밖이거나 세션 id 형식이 어긋나거나 재개 미지원 하네스면 fresh + full payload 로 진행한다(안내 1줄·차단 아님)"))
        .arg(opt("fresh", "fresh", "REASON").help("같은 ticket+role 완료 기록이 있어도 의도적으로 새 세션을 시작한다. 비어 있지 않은 사유가 필요하며 raw 출력 기록 항목에 적힌다"))
        .arg(opt("attach_raw", "attach-raw", "T-NNNN|RECORD-ID").help("지목 raw 마감 레코드의 최종 reply 원문을 합성 프롬프트 말미의 '직전 검토 보고 원문' 절에 첨부한다. 티켓 표기면 그 티켓의 최근 완료 레코드이며, 미존재·미마감·raw/reply 손상은 rc=1"))
        .arg(flag("dry_run", "dry-run").help("합성 프롬프트 요약 + argv 만 출력·미실행(비활성이어도 허용)"))
        .subcommands(crate::delegate_sub_cli::delegate_subcommands())
}

/// 이 명령의 사용법을 단 검사 오류(종료 2). 뿌리 명령을 세워 사용법 줄이 `pm delegate` 로 시작한다.
pub fn usage_error(message: &str) -> clap::Error {
    let mut root = crate::cli::command();
    root.build();
    let command = root.find_subcommand_mut(DELEGATE_COMMAND).expect("등록한 하위 명령");
    command.error(ErrorKind::ValueValidation, message)
}

fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

fn path(matches: &ArgMatches, id: &str) -> Option<PathBuf> {
    matches.get_one::<PathBuf>(id).cloned()
}

/// `pm delegate …` 해석. 평면 인자는 Python `_validate_args` 의 파일 시스템 밖 검사를 같은 차례로 한다.
pub fn parse_delegate(matches: &ArgMatches) -> Result<DelegateCommand, clap::Error> {
    if let Some((name, sub)) = matches.subcommand() {
        return crate::delegate_sub_cli::parse_delegate_sub(name, sub).map(DelegateCommand::Sub);
    }
    let args = RunArgs {
        role: text(matches, "role").expect("clap 이 확인한 필수 인자"),
        prompt_file: path(matches, "prompt_file"),
        cwd: path(matches, "cwd").expect("clap 이 확인한 필수 인자"),
        tier: text(matches, "tier"),
        harness: text(matches, "harness"),
        model: text(matches, "model"),
        reasoning: text(matches, "reasoning"),
        timeout: matches.get_one::<u64>("timeout").copied(),
        output_dir: path(matches, "output_dir"),
        ticket: text(matches, "ticket"),
        cluster: text(matches, "cluster"),
        focus: path(matches, "focus"),
        resume_from: text(matches, "resume_from"),
        fresh: text(matches, "fresh"),
        attach_raw: text(matches, "attach_raw"),
        dry_run: matches.get_flag("dry_run"),
    };
    if let Some(message) = validation_error(&args) {
        return Err(usage_error(message));
    }
    Ok(DelegateCommand::Run(args))
}

fn present(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|text| !text.is_empty())
}

/// `_validate_args` 의 순수 검사(실경로·뿌리 확인 밖). 첫 위반 글.
fn validation_error(args: &RunArgs) -> Option<&'static str> {
    if !args.cwd.is_absolute() {
        return Some("--cwd 는 절대경로여야 한다(모든 역할 필수·기본값 없음).");
    }
    if args.tier.is_some() && !TIERED_ROLES.contains(&args.role.as_str()) {
        return Some("--tier 는 developer 전용이다(비-개발 역할 지정 = usage error·무시 아님).");
    }
    if let Some(cluster) = &args.cluster {
        if args.role != INTERNAL_REVIEW_ROLE {
            return Some("--cluster 는 code-reviewer 역할 전용이다(리뷰 단위 = 묶음).");
        }
        if args.ticket.is_some() {
            return Some("--cluster 는 --ticket 과 병용할 수 없다(대상이 둘이 된다).");
        }
        if args.prompt_file.is_some() {
            return Some("--cluster 는 프롬프트를 엔진이 조립한다 — --prompt-file 을 주지 않는다.");
        }
        if !is_valid_cluster_id(cluster) {
            return Some("--cluster 는 board 묶음 기록 id 형식이어야 한다.");
        }
    } else if args.role == INTERNAL_REVIEW_ROLE {
        return Some("code-reviewer 는 --cluster 가 필수다(리뷰 단위 = 묶음).");
    } else if args.prompt_file.is_none() {
        return Some("--prompt-file 은 필수다(엔진이 조립하는 --cluster 묶음 리뷰만 예외).");
    }
    if args.focus.is_some() && args.cluster.is_none() {
        return Some("--focus 는 --cluster 전용이다.");
    }
    if present(&args.harness) != present(&args.model) {
        return Some("--harness 와 --model 은 동반 필수(부분 override 금지·원자 tuple).");
    }
    if args.reasoning.is_some() && !(present(&args.harness) && present(&args.model)) {
        return Some("--reasoning 은 --harness/--model 동반 시만 허용된다.");
    }
    if args.timeout == Some(0) {
        return Some("--timeout 은 양의 정수여야 한다(0/음수 금지).");
    }
    if args.fresh.as_deref().is_some_and(|reason| py_strip(reason).is_empty()) {
        return Some("--fresh 는 비어 있지 않은 사유가 필요하다.");
    }
    if args.fresh.is_some() && args.resume_from.is_some() {
        return Some("--fresh 와 --resume-from 은 병용할 수 없다(새 세션/기존 세션 의도 충돌).");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, PmCommand};
    use std::ffi::OsString;

    const CWD: &str = if cfg!(windows) { r"C:\w\code_1" } else { "/w/code_1" };

    fn run(extra: &[&str]) -> Result<RunArgs, clap::Error> {
        let mut argv: Vec<OsString> = ["pm", "delegate"].iter().map(OsString::from).collect();
        argv.extend(extra.iter().map(OsString::from));
        match parse(argv)?.command {
            PmCommand::Delegate(DelegateCommand::Run(args)) => Ok(args),
            _ => panic!("delegate 가 아님"),
        }
    }

    fn error(extra: &[&str]) -> (clap::error::ErrorKind, String) {
        let error = run(extra).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{extra:?}");
        (error.kind(), error.render().to_string())
    }

    fn base(extra: &[&str]) -> Vec<String> {
        let mut argv = vec!["--role".to_string(), "developer".into(), "--cwd".into(), CWD.into(), "--prompt-file".into(), "p.md".into()];
        argv.extend(extra.iter().map(|value| value.to_string()));
        argv
    }

    fn base_error(extra: &[&str]) -> String {
        let argv = base(extra);
        error(&argv.iter().map(String::as_str).collect::<Vec<_>>()).1
    }

    /// 표 4-2 차례 0 — clap 수준 오류(A01·A03·A17·A19·A25)는 종료 2.
    #[test]
    fn clap_level_errors_exit_2() {
        assert!(error(&[]).1.contains("--role <ROLE>"));
        assert!(base_error(&["--bogus"]).contains("--bogus"));
        assert!(error(&["--role", "bogus", "--cwd", CWD]).1.contains("bogus"));
        assert!(base_error(&["--timeout", "abc"]).contains("abc"));
        assert!(base_error(&["--timeout", "-1"]).contains("-1"));
    }

    /// D13(줄인 범위): argparse 와 clap 이 다르게 받는 꼴. 끝의 맨 `--` 는 clap 이 받고(argparse 는 `unrecognized arguments: --` 종료 2),
    /// `--timeout` 의 `+5` 는 둘 다 받고 ` 5`·`5_0` 은 clap 만 거절한다(argparse `int()` 는 받음).
    #[test]
    fn argparse_quirks_are_not_matched() {
        let argv = base(&["--"]);
        assert!(run(&argv.iter().map(String::as_str).collect::<Vec<_>>()).is_ok());
        let argv = base(&["--timeout", "+5"]);
        assert_eq!(run(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap().timeout, Some(5));
        assert!(base_error(&["--timeout", " 5"]).starts_with("error: "));
        assert!(base_error(&["--timeout", "5_0"]).starts_with("error: "));
    }

    /// 표 4-2 차례 1·4~10 — Python 글 그대로, clap 오류 꼴, 종료 2(A02·A04~A14·A16). Python 시험
    /// `test_validate_args_*`·`test_cluster_flag_*`·`test_fresh_*` 를 바꿔 옮김.
    #[test]
    fn validation_messages_match_python_in_order() {
        let check = |argv: &[&str], message: &str| {
            let (kind, text) = error(argv);
            assert_eq!(kind, ErrorKind::ValueValidation, "{argv:?}");
            assert!(text.starts_with(&format!("error: {message}\n")), "{argv:?}: {text}");
            assert!(text.contains("Usage: pm delegate ") && text.ends_with("For more information, try '--help'.\n"), "{text}");
        };
        check(&["--role", "developer", "--cwd", "rel", "--prompt-file", "p"], "--cwd 는 절대경로여야 한다(모든 역할 필수·기본값 없음).");
        check(&["--role", "developer", "--cwd", CWD], "--prompt-file 은 필수다(엔진이 조립하는 --cluster 묶음 리뷰만 예외).");
        check(&["--role", "architect", "--cwd", CWD, "--prompt-file", "p", "--tier", "hard"], "--tier 는 developer 전용이다(비-개발 역할 지정 = usage error·무시 아님).");
        check(&["--role", "code-reviewer", "--cwd", CWD, "--cluster", "C-x", "--ticket", "T-0001"], "--cluster 는 --ticket 과 병용할 수 없다(대상이 둘이 된다).");
        check(&["--role", "developer", "--cwd", CWD, "--cluster", "C-x"], "--cluster 는 code-reviewer 역할 전용이다(리뷰 단위 = 묶음).");
        check(&["--role", "code-reviewer", "--cwd", CWD, "--cluster", "C-x", "--prompt-file", "p"], "--cluster 는 프롬프트를 엔진이 조립한다 — --prompt-file 을 주지 않는다.");
        check(&["--role", "code-reviewer", "--cwd", CWD, "--cluster", "bad id"], "--cluster 는 board 묶음 기록 id 형식이어야 한다.");
        check(&["--role", "code-reviewer", "--cwd", CWD, "--prompt-file", "p"], "code-reviewer 는 --cluster 가 필수다(리뷰 단위 = 묶음).");
        let base_check = |extra: &[&str], message: &str| {
            let argv = base(extra);
            check(&argv.iter().map(String::as_str).collect::<Vec<_>>(), message);
        };
        base_check(&["--focus", "f.md"], "--focus 는 --cluster 전용이다.");
        base_check(&["--harness", "codex"], "--harness 와 --model 은 동반 필수(부분 override 금지·원자 tuple).");
        base_check(&["--model", "m"], "--harness 와 --model 은 동반 필수(부분 override 금지·원자 tuple).");
        base_check(&["--reasoning", "high"], "--reasoning 은 --harness/--model 동반 시만 허용된다.");
        base_check(&["--timeout", "0"], "--timeout 은 양의 정수여야 한다(0/음수 금지).");
        base_check(&["--fresh", "  "], "--fresh 는 비어 있지 않은 사유가 필요하다.");
        base_check(&["--fresh", "why", "--resume-from", "T-0001"], "--fresh 와 --resume-from 은 병용할 수 없다(새 세션/기존 세션 의도 충돌).");
        // 첫 위반만: 상대 --cwd 가 --tier 보다 먼저.
        check(&["--role", "architect", "--cwd", "rel", "--tier", "hard"], "--cwd 는 절대경로여야 한다(모든 역할 필수·기본값 없음).");
    }

    /// 인자 표 4-1 — 받은 값 그대로.
    #[test]
    fn flat_arguments_parse_into_run_args() {
        let argv = base(&["--tier", "hard", "--harness", "codex", "--model", "m", "--reasoning", "high", "--timeout", "30", "--output-dir", "o", "--ticket", "T-0001", "--fresh", "r", "--attach-raw", "T-0002", "--dry-run"]);
        let args = run(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
        assert_eq!(args.tier.as_deref(), Some("hard"));
        assert_eq!((args.harness.as_deref(), args.model.as_deref(), args.reasoning.as_deref()), (Some("codex"), Some("m"), Some("high")));
        assert_eq!((args.timeout, args.dry_run), (Some(30), true));
        assert_eq!(args.output_dir, Some(PathBuf::from("o")));
        assert_eq!((args.ticket.as_deref(), args.fresh.as_deref(), args.attach_raw.as_deref()), (Some("T-0001"), Some("r"), Some("T-0002")));
        let review = run(&["--role", "code-reviewer", "--cwd", CWD, "--cluster", "C-plain", "--focus", "f.md"]).unwrap();
        assert_eq!((review.cluster.as_deref(), review.focus), (Some("C-plain"), Some(PathBuf::from("f.md"))));
    }

    /// `test_help_documents_classification_coverage_boundary`·`test_help_documents_opt_in_claude_opus_fallback_example`·
    /// `test_help_documents_ticket_scope_flag` — `--help` 가 대체 동작 예시, 분류 범위, `--ticket` 의 범위 판정을 적는다(종료 0).
    #[test]
    fn help_documents_fallback_classification_and_ticket_scope() {
        let error = run(&["--help"]).unwrap_err();
        assert_eq!(error.exit_code(), 0);
        let text = error.render().to_string();
        assert!(text.starts_with("역할 위임 채널 (마스터 스위치 delegate.enabled·기본 ON·채널 무관)\n"), "{text}");
        assert!(text.contains("delegate.developer.fallback.harness=claude\n  delegate.developer.fallback.model=opus"));
        assert!(text.contains("실패 분류 커버리지: codex 실근거와 claude 2.1.220 실측/바이너리 enum"));
        assert!(text.contains("touches 로 범위 밖 변경을 경고 판정"));
    }

    /// R4-10 설계 메모: 뿌리의 `infer_long_args` 가 하위 명령에도 걸려 줄임말을 받는다(Python argparse 와 같음). 그래서 D13 의 "줄임말
    /// 거절" 은 틀린 기록이라 지운다. 모호한 줄임말은 두 판 모두 오류다.
    #[test]
    fn abbreviated_long_arguments_are_accepted_like_argparse() {
        let args = run(&["--rol", "developer", "--cw", CWD, "--prompt", "p.md", "--dry"]).unwrap();
        assert_eq!((args.role.as_str(), args.dry_run), ("developer", true));
        assert_eq!(args.prompt_file, Some(PathBuf::from("p.md")));
        let argv = base(&["--re", "x"]);
        assert!(run(&argv.iter().map(String::as_str).collect::<Vec<_>>()).is_err(), "--reasoning·--resume-from 모호");
    }
}
