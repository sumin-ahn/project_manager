//! `pm delegate` 하위 명령 인자 해석 (Python `cli/delegate_cmd.build_subcommand_parser`·`_cmd_raw`·`_cmd_raw_close` 의
//! 파서와 처리 함수 앞머리의 순수 검사).
//!
//! 하위 명령은 `ticket`(prepare·collect·abandon·copies), `raw`(목록, `close`)이다. 파일 시스템을 보지 않는 검사(id 꼴, 역할 조합, 양수,
//! 절대 경로)는 여기서 하고 clap 오류 꼴(종료 2, 글은 Python 글)로 낸다. Python 은 이 검사 일부를 `--cwd`·소유 홈·스위치·채널
//! 경고 뒤에 했다(D4: 오류가 둘 이상일 때만 다르다). developer 밖 역할의 `--tier` 는 해석 오류다(D3, 평면 실행과 같은 글).

use crate::cli::{flag, slot_value, value};
use clap::error::ErrorKind;
use clap::{Arg, ArgGroup, ArgMatches, Command};
use pm_core::conf_schema::TIERED_ROLES;
use pm_core::delegate_model_rules::TIER_CHOICES;
use pm_core::review::INTERNAL_REVIEW_ROLE;
use pm_core::ticket_rules::is_valid_ticket_id;
use pm_core::cluster_rules::is_valid_cluster_id;
use std::path::PathBuf;

/// 하위 명령 이름(Python `delegate_run.main` 의 첫 토큰 분기).
pub const SUBCOMMANDS: [&str; 2] = ["ticket", "raw"];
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

/// `pm delegate <하위 명령>` 해석 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegateSub {
    TicketPrepare(PrepareArgs),
    TicketCollect { copy: PathBuf, cwd: PathBuf },
    TicketAbandon(AbandonArgs),
    TicketCopies { ticket: Option<String>, uncollected: bool },
    Raw(RawListArgs),
    RawClose(RawCloseArgs),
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

/// 하위 명령 둘(평면 실행 명령에 `.subcommands(…)` 로 붙인다).
pub fn delegate_subcommands() -> Vec<Command> {
    vec![
        ticket_command(),
        raw_command(),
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

/// 하위 명령 해석과 순수 검사(첫 위반 글).
pub fn parse_delegate_sub(name: &str, m: &ArgMatches) -> Result<DelegateSub, clap::Error> {
    Ok(match name {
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
