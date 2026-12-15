//! `pm delegate` 하위 명령 인자 해석 (Python `cli/delegate_cmd.build_subcommand_parser`·`_cmd_raw`·`_cmd_raw_close`·`_cmd_rounds`·
//! `_cmd_lint` 의 파서와 처리 함수 앞머리의 순수 검사).
//!
//! 하위 명령은 `ticket`(prepare·collect·abandon·copies), `raw`(목록, `close`), `rounds resolve`, `review`(accepted·
//! disposition-template·verify-template), `lint`, `changelog material` 이다. 파일 시스템을 보지 않는 검사(id 꼴, 역할 조합, 양수,
//! 절대 경로)는 여기서 하고 clap 오류 꼴(종료 2, 글은 Python 글)로 낸다. Python 은 이 검사 일부를 `--cwd`·소유 홈·스위치·채널
//! 경고 뒤에 했다(D4: 오류가 둘 이상일 때만 다르다). developer 밖 역할의 `--tier` 는 해석 오류다(D3, 평면 실행과 같은 글).

use crate::cli::{flag, slot_value, value};
use clap::error::ErrorKind;
use clap::{Arg, ArgGroup, ArgMatches, Command};
use pm_core::conf_schema::TIERED_ROLES;
use pm_core::delegate_run_rules::TIER_CHOICES;
use pm_core::identity_args::{parse_identity, Identity};
use pm_core::review::{INTERNAL_REVIEW_ROLE, REVIEW_ROLES};
use pm_core::ticket_rules::is_valid_ticket_id;
use pm_infra::delegate_records::is_valid_cluster_id;
use std::path::PathBuf;

/// 하위 명령 이름(Python `delegate_run.main` 의 첫 토큰 분기).
pub const SUBCOMMANDS: [&str; 6] = ["ticket", "raw", "rounds", "review", "lint", "changelog"];
/// `ticket prepare --role` 선택지(Python `sorted(TICKET_COPY_ROLES - {additional-reviewer, researcher})`).
const PREPARE_ROLES: [&str; 3] = ["architect", "code-reviewer", "developer"];
const RAW_LIMIT_DEFAULT: &str = "20";
const RAW_CLOSE_NOTE_DEFAULT: &str = "수동 마감(raw close)";
const TICKET_ID_FORM: &str = "--ticket은 board 발행 ticket ID 형식이어야 합니다";
const CLUSTER_ID_FORM: &str = "--cluster는 board 묶음 기록 id 형식이어야 합니다";
const TIER_DEVELOPER_ONLY: &str = "--tier 는 developer 전용이다(비-개발 역할 지정 = usage error·무시 아님).";
const POSITIVE_ORDINAL: &str = "1 이상의 라운드 순번이어야 합니다";

/// 준비 대상(`--ticket` 또는 `--cluster`, clap 묶음이 하나만 받는다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareTarget {
    Ticket(String),
    Cluster(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareArgs {
    pub target: PrepareTarget,
    pub role: String,
    pub focus: Option<PathBuf>,
    /// 실제 등급(developer 의 `--tier`, 그 밖은 normal).
    pub tier: String,
    pub reopen_ordinal: Option<u64>,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbandonArgs {
    pub copy: PathBuf,
    pub cwd: PathBuf,
    pub assume_dead: bool,
    pub superseded_by: Option<u64>,
    pub discard_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawListArgs {
    pub unfinished: bool,
    pub limit: usize,
    pub output_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawCloseArgs {
    pub record_ids: Vec<String>,
    pub note: String,
    pub force: bool,
    pub output_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewTarget {
    Ticket(String),
    Cluster(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewKind {
    Accepted,
    DispositionTemplate { ordinal: Option<u64>, reviewer_role: Option<String> },
    VerifyTemplate { round: Option<u64> },
}

impl ReviewKind {
    /// Python `args.review_command`.
    pub fn name(&self) -> &'static str {
        match self {
            ReviewKind::Accepted => "accepted",
            ReviewKind::DispositionTemplate { .. } => "disposition-template",
            ReviewKind::VerifyTemplate { .. } => "verify-template",
        }
    }
}

/// `pm delegate <하위 명령>` 해석 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegateSub {
    TicketPrepare(PrepareArgs),
    TicketCollect { copy: PathBuf, cwd: PathBuf },
    TicketAbandon(AbandonArgs),
    TicketCopies { ticket: Option<String>, uncollected: bool },
    Raw(RawListArgs),
    RawClose(RawCloseArgs),
    RoundsResolve { cluster: String, identity: Identity },
    Review { kind: ReviewKind, target: ReviewTarget },
    Lint,
    ChangelogMaterial { since: String },
}

fn opt(id: &'static str, long: &'static str, value_name: &'static str) -> Arg {
    value(id).long(long).value_name(value_name)
}

fn ordinal_arg(id: &'static str, long: &'static str) -> Arg {
    opt(id, long, "N").value_parser(slot_value)
}

fn target_args(command: Command, cluster_help: &'static str) -> Command {
    command
        .arg(opt("ticket", "ticket", "T-NNNN"))
        .arg(opt("cluster", "cluster", "C-<ticket-group>").help(cluster_help))
        .group(ArgGroup::new("target").args(["ticket", "cluster"]).required(true))
}

fn group(name: &'static str, about: &'static str) -> Command {
    Command::new(name).about(about).disable_help_subcommand(true).subcommand_required(true)
}

fn ticket_command() -> Command {
    let prepare = target_args(
        Command::new("prepare").about("board 에 라운드 순번을 예약하고 slot run-dir 을 준비"),
        "묶음 기록의 멤버 전부에 라운드를 예약한다(run-dir 1 · 라운드 파일 N)",
    )
    .arg(opt("role", "role", "ROLE").required(true).value_parser(PREPARE_ROLES).help("code-reviewer 는 --cluster 로만 준비한다(리뷰 단위 = 묶음 · 엔진 프롬프트 파일을 낸다)"))
    .arg(opt("focus", "focus", "PATH").value_parser(clap::value_parser!(PathBuf)).help("PM 검토 중점 문단 파일(code-reviewer 전용) — 엔진 프롬프트에 그대로 실린다"))
    .arg(opt("tier", "tier", "TIER").value_parser(TIER_CHOICES).help("developer 2티어(normal/hard·비-개발 역할 지정 시 usage error)"))
    .arg(ordinal_arg("reopen_ordinal", "reopen-ordinal").help("이미 예약된 순번 N 을 다시 연다(이어 시키는 단계 — 새 순번을 만들지 않는다)"))
    .arg(opt("cwd", "cwd", "ABSPATH").required(true).value_parser(clap::value_parser!(PathBuf)));
    let copy_and_cwd = |command: Command| {
        command
            .arg(opt("copy", "copy", "ABSPATH").required(true).value_parser(clap::value_parser!(PathBuf)))
            .arg(opt("cwd", "cwd", "ABSPATH").required(true).value_parser(clap::value_parser!(PathBuf)))
    };
    let collect = copy_and_cwd(Command::new("collect").about("slot 라운드 파일로 board 라운드 파일을 교체하고 run 을 닫음"));
    let abandon = copy_and_cwd(Command::new("abandon").about("kill 로 죽은 예약을 포기 — 기록 행 마감 + board 라운드 정리 + run-dir 닫음"))
        .arg(flag("assume_dead", "assume-dead").help("run 이 끝났음을 운영자가 확인했다 (종료 증거가 없거나 소유 pid 가 살아 있어도 진행)"))
        .arg(ordinal_arg("superseded_by", "superseded-by").help("이 라운드는 재실행된 ordinal N 라운드로 대체됐다"))
        .arg(opt("discard_reason", "discard-reason", "사유").help("이 라운드를 폐기한다(재실행 대체가 아니다)"));
    let copies = Command::new("copies")
        .about("PM 홈 위임 라운드 기록 조회")
        .arg(opt("ticket", "ticket", "T-NNNN"))
        .arg(flag("uncollected", "uncollected").help("돌려받지 않은 준비만 표시"));
    group("ticket", "slot 라운드 파일 준비·PM 홈 board 라운드 돌려받기").subcommands([prepare, collect, abandon, copies])
}

fn raw_command() -> Command {
    let output_dir = || opt("output_dir", "output-dir", "DIR").value_parser(clap::value_parser!(PathBuf));
    let close = Command::new("close")
        .about("kill·비정상 종료로 남은 raw 출력 기록 항목 수동 마감")
        .arg(value("record_ids").value_name("RECORD-ID").num_args(1..).required(true))
        .arg(opt("note", "note", "NOTE").default_value(RAW_CLOSE_NOTE_DEFAULT).help("마감 사유"))
        .arg(flag("force", "force").help("생존 PID가 있어도 마감"))
        .arg(output_dir().help("마감할 raw 출력 디렉터리(그 안의 raw_outputs.json 기록 파일)"));
    Command::new("raw")
        .about("최근 위임·추가 리뷰 raw 출력 기록 조회; close로 미마감 레코드 수동 마감")
        .disable_help_subcommand(true)
        .args_conflicts_with_subcommands(true)
        .arg(flag("unfinished", "unfinished").help("미마감 레코드만 표시"))
        .arg(opt("limit", "limit", "LIMIT").value_parser(slot_value).default_value(RAW_LIMIT_DEFAULT).help("최대 표시 건수(기본 20)"))
        .arg(output_dir().help("조회할 raw 출력 디렉토리(그 안의 raw_outputs.json 기록 파일)"))
        .subcommand(close)
}

fn rounds_command() -> Command {
    let resolve = Command::new("resolve")
        .about("묶음 멤버마다 남은 리뷰 지적을 현재 fix 의 기계 확인으로 기입하고 완료 판정을 연다")
        .arg(opt("cluster", "cluster", "C-<ticket-group>").required(true).help("묶음 멤버 전부를 대상으로 한다(확인 커맨드는 엔진이 실행)"))
        .arg(flag("pm_verified", "pm-verified").required(true).help("기계 확인 증거로 해소"))
        .arg(opt("repo", "repo", "이름"))
        .arg(opt("slot", "slot", "N").value_parser(slot_value))
        .arg(opt("task", "task", "이름"));
    group("rounds", "code-reviewer 남은 리뷰 지적의 기계 확인 생성·기입").subcommand(resolve)
}

fn review_command() -> Command {
    let cluster_help = "묶음 멤버 전부의 출력을 티켓별로 이어 낸다(내부는 티켓 반복)";
    let accepted = target_args(Command::new("accepted").about("티켓 라운드에서 developer에게 허용된 finding만 렌더"), cluster_help);
    let disposition = target_args(Command::new("disposition-template").about("리뷰 라운드의 미판정 finding ID를 PM disposition 빈 양식으로 렌더"), cluster_help)
        .arg(ordinal_arg("ordinal", "ordinal").help("대상 reviewer ordinal (기본: 최신 절)"))
        .arg(opt("reviewer_role", "reviewer-role", "ROLE").value_parser(REVIEW_ROLES).help("대상 리뷰 채널 (기본: 두 채널 통틀어 최신 절의 채널)"));
    let verify = target_args(Command::new("verify-template").about("accepted finding 의 기계 확인 대상을 pm-review-confirmation-v1 빈 양식으로 렌더"), cluster_help)
        .arg(ordinal_arg("round", "round").help("그 developer 라운드 시점까지의 누적으로 판정 (기본: 티켓 전역 누적)"));
    group("review", "PM disposition을 적용해 수락한 리뷰 지적만 추린 목록").subcommands([accepted, disposition, verify])
}

fn changelog_command() -> Command {
    let material = Command::new("material")
        .about("완료 시점이 지정 rev 이후인 done 티켓의 목표·결정·완료 조건을 재료로 낸다")
        .arg(opt("since", "since", "<tag|rev>").required(true).help("구간 시작 — 코드 체크아웃에서 이 rev 의 커밋 시각을 해소해 완료 시점과 비교한다"));
    group("changelog", "완료 티켓 본문에서 릴리즈 노트 재료 추출(문안은 PM)").subcommand(material)
}

/// 하위 명령 여섯(평면 실행 명령에 `.subcommands(…)` 로 붙인다).
pub fn delegate_subcommands() -> Vec<Command> {
    vec![
        ticket_command(),
        raw_command(),
        rounds_command(),
        review_command(),
        Command::new("lint").about("delegate 설정 일치 점검 — 동일-모델 dev/reviewer 경고(never-block)."),
        changelog_command(),
    ]
}

/// `pm delegate <path…>` 의 사용법을 단 검사 오류(종료 2).
fn usage_error(path: &[&str], message: &str) -> clap::Error {
    let mut root = crate::cli::command();
    root.build();
    let mut current = root.find_subcommand_mut(crate::delegate_cli::DELEGATE_COMMAND).expect("등록한 하위 명령");
    for name in path {
        current = current.find_subcommand_mut(name).expect("등록한 하위 명령");
    }
    current.error(ErrorKind::ValueValidation, message)
}

fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

fn path(matches: &ArgMatches, id: &str) -> Option<PathBuf> {
    matches.get_one::<PathBuf>(id).cloned()
}

fn required_path(matches: &ArgMatches, id: &str) -> PathBuf {
    path(matches, id).expect("clap 이 확인한 필수 인자")
}

/// 순번 인자(`py_int` 로 읽은 정수). 음수는 u64 로 옮기지 못해 해석 오류다.
fn ordinal(matches: &ArgMatches, id: &str, path: &[&str], flag: &str) -> Result<Option<u64>, clap::Error> {
    match matches.get_one::<i64>(id) {
        None => Ok(None),
        Some(number) => u64::try_from(*number).map(Some).map_err(|_| usage_error(path, &format!("{flag} 은 {POSITIVE_ORDINAL}"))),
    }
}

fn review_target(matches: &ArgMatches, path: &[&str]) -> Result<ReviewTarget, clap::Error> {
    match (text(matches, "ticket"), text(matches, "cluster")) {
        (Some(ticket), _) if !is_valid_ticket_id(&ticket) => Err(usage_error(path, TICKET_ID_FORM)),
        (Some(ticket), _) => Ok(ReviewTarget::Ticket(ticket)),
        (None, Some(cluster)) if !is_valid_cluster_id(&cluster) => Err(usage_error(path, CLUSTER_ID_FORM)),
        (None, Some(cluster)) => Ok(ReviewTarget::Cluster(cluster)),
        (None, None) => unreachable!("clap 묶음이 대상 하나를 요구한다"),
    }
}

/// 하위 명령 해석과 순수 검사(첫 위반 글).
pub fn parse_delegate_sub(name: &str, m: &ArgMatches) -> Result<DelegateSub, clap::Error> {
    Ok(match name {
        "lint" => DelegateSub::Lint,
        "ticket" => parse_ticket(m)?,
        "raw" => match m.subcommand() {
            Some(("close", close)) => DelegateSub::RawClose(RawCloseArgs {
                record_ids: close.get_many::<String>("record_ids").map(|values| values.cloned().collect()).unwrap_or_default(),
                note: text(close, "note").unwrap_or_else(|| RAW_CLOSE_NOTE_DEFAULT.to_string()),
                force: close.get_flag("force"),
                output_dir: path(close, "output_dir"),
            }),
            _ => {
                let limit = *m.get_one::<i64>("limit").expect("기본값이 있다");
                let limit = usize::try_from(limit).ok().filter(|limit| *limit > 0).ok_or_else(|| usage_error(&["raw"], "--limit은 양수여야 합니다"))?;
                DelegateSub::Raw(RawListArgs { unfinished: m.get_flag("unfinished"), limit, output_dir: path(m, "output_dir") })
            }
        },
        "rounds" => {
            let (_, resolve) = m.subcommand().expect("rounds 의 하위 명령은 필수");
            let path = ["rounds", "resolve"];
            let identity = parse_identity(text(resolve, "repo").as_deref(), resolve.get_one::<i64>("slot").copied(), text(resolve, "task").as_deref())
                .map_err(|error| usage_error(&path, &error.to_string()))?;
            let cluster = text(resolve, "cluster").expect("clap 이 확인한 필수 인자");
            if !is_valid_cluster_id(&cluster) {
                return Err(usage_error(&path, CLUSTER_ID_FORM));
            }
            DelegateSub::RoundsResolve { cluster, identity }
        }
        "review" => {
            let (action, sub) = m.subcommand().expect("review 의 하위 명령은 필수");
            let path = ["review", action];
            let kind = match action {
                "accepted" => ReviewKind::Accepted,
                "disposition-template" => ReviewKind::DispositionTemplate {
                    ordinal: ordinal(sub, "ordinal", &path, "--ordinal")?,
                    reviewer_role: text(sub, "reviewer_role"),
                },
                "verify-template" => ReviewKind::VerifyTemplate { round: ordinal(sub, "round", &path, "--round")? },
                other => unreachable!("정의하지 않은 review 하위 명령: {other}"),
            };
            DelegateSub::Review { kind, target: review_target(sub, &path)? }
        }
        "changelog" => {
            let (_, material) = m.subcommand().expect("changelog 의 하위 명령은 필수");
            DelegateSub::ChangelogMaterial { since: text(material, "since").expect("clap 이 확인한 필수 인자") }
        }
        other => unreachable!("정의하지 않은 delegate 하위 명령: {other}"),
    })
}

fn parse_ticket(m: &ArgMatches) -> Result<DelegateSub, clap::Error> {
    let (action, sub) = m.subcommand().expect("ticket 의 하위 명령은 필수");
    let path = ["ticket", action];
    let absolute_copy = |copy: PathBuf| {
        if copy.is_absolute() { Ok(copy) } else { Err(usage_error(&path, "--copy 는 prepare가 출력한 절대경로여야 합니다")) }
    };
    Ok(match action {
        "prepare" => {
            let role = text(sub, "role").expect("clap 이 확인한 필수 인자");
            let target = match (text(sub, "ticket"), text(sub, "cluster")) {
                (Some(ticket), _) if !is_valid_ticket_id(&ticket) => return Err(usage_error(&path, TICKET_ID_FORM)),
                (Some(ticket), _) => PrepareTarget::Ticket(ticket),
                (None, Some(cluster)) if !is_valid_cluster_id(&cluster) => return Err(usage_error(&path, CLUSTER_ID_FORM)),
                (None, Some(cluster)) => PrepareTarget::Cluster(cluster),
                (None, None) => unreachable!("clap 묶음이 대상 하나를 요구한다"),
            };
            if role == INTERNAL_REVIEW_ROLE && matches!(target, PrepareTarget::Ticket(_)) {
                return Err(usage_error(&path, "code-reviewer 는 --cluster 로만 준비합니다(리뷰 단위 = 묶음)"));
            }
            let focus = path_of(sub, "focus");
            if focus.is_some() && role != INTERNAL_REVIEW_ROLE {
                return Err(usage_error(&path, "--focus 는 code-reviewer 준비 전용입니다"));
            }
            let tier = text(sub, "tier");
            if tier.is_some() && !TIERED_ROLES.contains(&role.as_str()) {
                return Err(usage_error(&path, TIER_DEVELOPER_ONLY));
            }
            let reopen_ordinal = match sub.get_one::<i64>("reopen_ordinal").copied() {
                None => None,
                Some(number) if number >= 1 => Some(u64::try_from(number).expect("1 이상")),
                Some(_) => return Err(usage_error(&path, &format!("--reopen-ordinal 은 {POSITIVE_ORDINAL}"))),
            };
            DelegateSub::TicketPrepare(PrepareArgs {
                target,
                role,
                focus,
                tier: tier.unwrap_or_else(|| TIER_CHOICES[0].to_string()),
                reopen_ordinal,
                cwd: required_path(sub, "cwd"),
            })
        }
        "collect" => DelegateSub::TicketCollect { copy: absolute_copy(required_path(sub, "copy"))?, cwd: required_path(sub, "cwd") },
        "abandon" => DelegateSub::TicketAbandon(AbandonArgs {
            copy: absolute_copy(required_path(sub, "copy"))?,
            cwd: required_path(sub, "cwd"),
            assume_dead: sub.get_flag("assume_dead"),
            superseded_by: ordinal(sub, "superseded_by", &path, "--superseded-by")?,
            discard_reason: text(sub, "discard_reason"),
        }),
        "copies" => {
            let ticket = text(sub, "ticket");
            if ticket.as_deref().is_some_and(|ticket| !is_valid_ticket_id(ticket)) {
                return Err(usage_error(&path, TICKET_ID_FORM));
            }
            DelegateSub::TicketCopies { ticket, uncollected: sub.get_flag("uncollected") }
        }
        other => unreachable!("정의하지 않은 ticket 하위 명령: {other}"),
    })
}

fn path_of(matches: &ArgMatches, id: &str) -> Option<PathBuf> {
    path(matches, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, PmCommand};
    use crate::delegate_cli::DelegateCommand;
    use std::ffi::OsString;

    const CWD: &str = if cfg!(windows) { r"C:\w\code_1" } else { "/w/code_1" };
    const COPY: &str = if cfg!(windows) { r"C:\w\x.md" } else { "/w/x.md" };

    fn sub(extra: &[&str]) -> Result<DelegateSub, clap::Error> {
        let mut argv: Vec<OsString> = ["pm", "delegate"].iter().map(OsString::from).collect();
        argv.extend(extra.iter().map(OsString::from));
        match parse(argv)?.command {
            PmCommand::Delegate(DelegateCommand::Sub(sub)) => Ok(sub),
            _ => panic!("하위 명령이 아님: {extra:?}"),
        }
    }

    fn error(extra: &[&str]) -> String {
        let error = sub(extra).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{extra:?}");
        error.render().to_string()
    }

    fn check(extra: &[&str], message: &str, usage: &str) {
        let text = error(extra);
        assert!(text.starts_with(&format!("error: {message}\n")), "{extra:?}: {text}");
        assert!(text.contains(&format!("Usage: pm delegate {usage}")), "{text}");
    }

    /// 표 4-2 의 순수 검사 — Python 글 그대로, clap 오류 꼴, 종료 2(A06·A08·A13·A14·A19·A20·A27~A31·A33·A34, B19 의 D3).
    #[test]
    fn pure_checks_come_first() {
        check(&["raw", "--limit", "0"], "--limit은 양수여야 합니다", "raw");
        check(&["raw", "--limit", "-3"], "--limit은 양수여야 합니다", "raw");
        check(&["rounds", "resolve", "--cluster", "bad", "--pm-verified"], CLUSTER_ID_FORM, "rounds resolve");
        check(&["rounds", "resolve", "--cluster", "C-gen", "--pm-verified", "--slot", "1"], "--slot 은 --repo 필수 — --repo <name> --slot <N>", "rounds resolve");
        check(&["rounds", "resolve", "--cluster", "bad", "--pm-verified", "--repo", "r", "--slot", "0"], "--slot 은 1 이상의 슬롯 번호여야 한다 (work/<repo>_<N>).", "rounds resolve");
        check(&["review", "accepted", "--ticket", "bad"], TICKET_ID_FORM, "review accepted");
        check(&["review", "verify-template", "--cluster", "bad"], CLUSTER_ID_FORM, "review verify-template");
        let prepare = |extra: &[&str]| {
            let mut argv = vec!["ticket", "prepare", "--cwd", CWD];
            argv.extend_from_slice(extra);
            argv.iter().map(|value| value.to_string()).collect::<Vec<_>>()
        };
        let prepare_check = |extra: &[&str], message: &str| {
            let argv = prepare(extra);
            check(&argv.iter().map(String::as_str).collect::<Vec<_>>(), message, "ticket prepare");
        };
        prepare_check(&["--ticket", "bad", "--role", "architect"], TICKET_ID_FORM);
        prepare_check(&["--cluster", "bad", "--role", "architect"], CLUSTER_ID_FORM);
        prepare_check(&["--ticket", "T-0002", "--role", "code-reviewer"], "code-reviewer 는 --cluster 로만 준비합니다(리뷰 단위 = 묶음)");
        prepare_check(&["--ticket", "T-0002", "--role", "architect", "--focus", "f"], "--focus 는 code-reviewer 준비 전용입니다");
        prepare_check(&["--ticket", "T-0002", "--role", "architect", "--tier", "hard"], TIER_DEVELOPER_ONLY);
        prepare_check(&["--ticket", "T-0002", "--role", "architect", "--reopen-ordinal", "0"], "--reopen-ordinal 은 1 이상의 라운드 순번이어야 합니다");
        // 첫 위반만: id 꼴이 역할 조합보다 먼저.
        prepare_check(&["--ticket", "bad", "--role", "code-reviewer", "--focus", "f"], TICKET_ID_FORM);
        check(&["ticket", "collect", "--copy", "rel.md", "--cwd", CWD], "--copy 는 prepare가 출력한 절대경로여야 합니다", "ticket collect");
        check(&["ticket", "abandon", "--copy", "rel.md", "--cwd", CWD], "--copy 는 prepare가 출력한 절대경로여야 합니다", "ticket abandon");
        check(&["ticket", "abandon", "--copy", COPY, "--cwd", CWD, "--superseded-by", "-1"], "--superseded-by 은 1 이상의 라운드 순번이어야 합니다", "ticket abandon");
        check(&["ticket", "copies", "--ticket", "bad"], TICKET_ID_FORM, "ticket copies");
    }

    /// clap 수준 오류(필수·선택지·정수·묶음·하위 명령 없음, A02·A03·A07·A09·A11·A12·A15~A18·A21~A26·A32·A36~A39) — 종료 2.
    #[test]
    fn clap_level_errors_exit_2() {
        for argv in [
            &["lint", "--x"][..], &["lint", "extra"], &["raw", "--limit", "abc"], &["raw", "close"], &["rounds"],
            &["rounds", "resolve", "--cluster", "C-gen"], &["rounds", "other"], &["review"], &["review", "accepted"],
            &["review", "accepted", "--ticket", "T-0002", "--cluster", "C-gen"], &["review", "disposition-template", "--ticket", "T-0002", "--reviewer-role", "x"],
            &["review", "verify-template", "--ticket", "T-0002", "--round", "abc"], &["review", "disposition-template", "--ticket", "T-0002", "--ordinal", "x"],
            &["ticket"], &["ticket", "prepare", "--role", "architect", "--cwd", CWD], &["ticket", "prepare", "--ticket", "T-0002", "--role", "researcher", "--cwd", CWD],
            &["ticket", "prepare", "--ticket", "T-0002", "--role", "architect", "--tier", "x", "--cwd", CWD],
            &["ticket", "abandon", "--copy", COPY, "--cwd", CWD, "--superseded-by", "x"], &["changelog"], &["changelog", "material"], &["changelog", "other"],
            &["raw", "--limit", "2", "close", "x"], &["lint", "--role", "developer"],
        ] {
            error(argv);
        }
    }

    /// 없앤 표면은 해석 오류 2(T4: `test_review_cli_has_no_background_or_wait`, `test_removed_cluster_subcommand_has_no_parser`,
    /// `test_rounds_cli_has_no_destructive_or_direct_value_surface`, `test_removed_cli_surface_is_gone` 를 목록 하나로). review 하위 명령은
    /// 셋뿐이고, ticket 은 prepare·collect·abandon·copies, raw 도움말은 활동을 '추가 리뷰' 로 부른다
    /// (`test_engine_cli_help_names_the_activity_as_additional_review`). `abandon` 은 `collect` 와 같은 `--copy`·`--cwd` 꼴이다
    /// (`test_abandon_cli_surface_matches_collect_argument_shape`).
    #[test]
    fn removed_surfaces_are_parse_errors() {
        for argv in [
            &["--role", "code-reviewer", "--cluster", "C-gen", "--cwd", CWD, "--background"][..],
            &["cluster", "wait", "--cluster", "C-gen", "--cwd", CWD],
            &["rounds", "recalculate", "--review-ticket", "T-8001"],
            &["rounds", "report"],
            &["--rounds-report"],
            &["rounds", "--rounds-report"],
            &["rounds", "resolve", "--review-ticket", "T-8001", "--pm-verified"],
            &["rounds", "delete", "--review-ticket", "T-0651"],
            &["rounds", "recalculate", "--review-ticket", "T-0651", "--must-fix", "0"],
            &["rounds", "resolve", "--review-ticket", "T-0651", "--into", "T-0654", "--delete"],
            &["rounds", "resolve", "--review-ticket", "T-0651", "--fixed", "T-0654", "--must-fix", "0"],
            &["ticket", "seal-backfill"],
            &["ticket", "prepare", "--ticket", "T-0002", "--role", "architect", "--cwd", CWD, "--transfer-from", "x"],
            &["ticket", "prepare", "--ticket", "T-0002", "--role", "architect", "--cwd", CWD, "--capability-stdin"],
            &["review", "other", "--ticket", "T-0002"],
        ] {
            let mut full: Vec<OsString> = ["pm", "delegate"].iter().map(OsString::from).collect();
            full.extend(argv.iter().map(OsString::from));
            assert_eq!(parse(full).err().map(|error| error.exit_code()), Some(2), "{argv:?}");
        }
        let names = |path: &[&str]| -> Vec<String> {
            let mut command = super::super::delegate_cli::delegate_command();
            for name in path {
                command = command.find_subcommand(name).unwrap().clone();
            }
            command.get_subcommands().map(|sub| sub.get_name().to_string()).collect()
        };
        assert_eq!(names(&["review"]), ["accepted", "disposition-template", "verify-template"]);
        assert_eq!(names(&["ticket"]), ["prepare", "collect", "abandon", "copies"]);
        let raw = super::super::delegate_cli::delegate_command().find_subcommand("raw").unwrap().clone().render_help().to_string();
        assert!(raw.contains("추가 리뷰"), "{raw}");
        assert_eq!(
            sub(&["ticket", "abandon", "--copy", COPY, "--cwd", CWD]).unwrap(),
            DelegateSub::TicketAbandon(AbandonArgs { copy: COPY.into(), cwd: CWD.into(), assume_dead: false, superseded_by: None, discard_reason: None })
        );
    }

    /// 받은 값 그대로(기본값 포함), 하위 명령은 평면 필수 인자 없이 해석된다. 줄임말은 두 판 모두 받는다(A56·A57).
    #[test]
    fn arguments_parse_into_values() {
        assert_eq!(sub(&["lint"]).unwrap(), DelegateSub::Lint);
        assert_eq!(sub(&["raw"]).unwrap(), DelegateSub::Raw(RawListArgs { unfinished: false, limit: 20, output_dir: None }));
        assert_eq!(sub(&["raw", "--lim", "2", "--unfinished"]).unwrap(), DelegateSub::Raw(RawListArgs { unfinished: true, limit: 2, output_dir: None }));
        assert_eq!(
            sub(&["raw", "close", "a", "b", "a", "--force", "--output-dir", "o"]).unwrap(),
            DelegateSub::RawClose(RawCloseArgs { record_ids: vec!["a".into(), "b".into(), "a".into()], note: "수동 마감(raw close)".into(), force: true, output_dir: Some("o".into()) })
        );
        let DelegateSub::TicketPrepare(args) = sub(&["ticket", "prepare", "--tick", "T-0002", "--role", "developer", "--tier", "hard", "--cwd", CWD]).unwrap() else { panic!() };
        assert_eq!((args.target, args.tier.as_str(), args.reopen_ordinal), (PrepareTarget::Ticket("T-0002".into()), "hard", None));
        let DelegateSub::TicketPrepare(args) = sub(&["ticket", "prepare", "--cluster", "C-gen", "--role", "code-reviewer", "--focus", "f.md", "--reopen-ordinal", "2", "--cwd", CWD]).unwrap() else { panic!() };
        assert_eq!((args.tier.as_str(), args.focus, args.reopen_ordinal), ("normal", Some(PathBuf::from("f.md")), Some(2)));
        assert_eq!(
            sub(&["ticket", "abandon", "--copy", COPY, "--cwd", CWD, "--assume-dead", "--superseded-by", "3", "--discard-reason", "r"]).unwrap(),
            DelegateSub::TicketAbandon(AbandonArgs { copy: COPY.into(), cwd: CWD.into(), assume_dead: true, superseded_by: Some(3), discard_reason: Some("r".into()) })
        );
        assert_eq!(sub(&["ticket", "copies", "--uncollected"]).unwrap(), DelegateSub::TicketCopies { ticket: None, uncollected: true });
        let DelegateSub::RoundsResolve { cluster, identity } = sub(&["rounds", "resolve", "--cluster", "C-gen", "--pm-verified", "--task", "t1"]).unwrap() else { panic!() };
        assert_eq!((cluster.as_str(), identity.task.as_deref()), ("C-gen", Some("t1")));
        assert_eq!(
            sub(&["review", "disposition-template", "--cluster", "C-gen", "--ordinal", "1", "--reviewer-role", "additional-reviewer"]).unwrap(),
            DelegateSub::Review { kind: ReviewKind::DispositionTemplate { ordinal: Some(1), reviewer_role: Some("additional-reviewer".into()) }, target: ReviewTarget::Cluster("C-gen".into()) }
        );
        assert_eq!(sub(&["changelog", "material", "--since", "v0"]).unwrap(), DelegateSub::ChangelogMaterial { since: "v0".into() });
    }

    /// D15: argparse 와 clap 이 다르게 받는 꼴 — 맨 `--` 는 clap 이 받고(argparse 종료 2), 전각 숫자는 해석 오류(argparse `int()` 는 받음).
    #[test]
    fn argparse_quirks_are_not_matched() {
        assert_eq!(sub(&["lint", "--"]).unwrap(), DelegateSub::Lint);
        assert!(error(&["raw", "--limit", "\u{ff12}"]).starts_with("error: "));
        assert!(error(&["raw", "--limit", "99999999999999999999"]).starts_with("error: "));
    }

    /// 평면 실행과 섞으면 clap 오류, 모르는 첫 토큰은 평면 해석의 오류(A40).
    #[test]
    fn subcommands_do_not_mix_with_flat_arguments() {
        error(&["--role", "developer", "lint"]);
        error(&["foo"]);
        assert_eq!(SUBCOMMANDS.to_vec(), delegate_subcommands().iter().map(|command| command.get_name().to_string()).collect::<Vec<_>>());
    }
}
