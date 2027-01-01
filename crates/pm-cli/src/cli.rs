//! 인자 정의와 해석 (Python `cli/board_cmd.build_parser` 의 list·show 와 R2-09·R2-10·R4-04 하위 명령 대응, clap).
//!
//! 도움말 글과 clap 오류 글은 Python 판과 맞추지 않는다. 종료 코드는 맞춘다(해석 오류 2, 도움말 0).
//! 값을 받는 인자는 모두 `-` 로 시작하는 수를 값으로 받는다(공통 규칙). `--slot` 은 Python `int()` 처럼 읽는다(`py_int`).

use crate::board_review::{parse_review, review_command, ReviewCommand};
use crate::config_cli::{self, ConfigCommand, WorktreeCommand};
use crate::fix_cmd::{fix_json_flag, DiscardArgs, EditArgs, ReopenArgs, UndoArgs};
use crate::rename_cmd::{dry_run_flag, json_flag};
use clap::error::ErrorKind;
use clap::{Arg, ArgAction, ArgMatches, Command};
use pm_core::engine_place_rules::CommandBranch;
use pm_core::design_rules::{DESIGN_NA, DESIGN_REQUIRED};
use pm_core::exit::Exit;
use pm_core::fix_rules::{list_edit, words, ListEdit, NOTHING};
use pm_core::review::ADDITIONAL_REVIEWER_ROLE;
use pm_core::round_rules::ROLE_LABELS;
use pm_core::ticket_rules::{is_valid_ticket_id, IDEA_STATUS_DIRS, STATUS_DIRS, TICKET_TIERS};
use pm_infra::ticket_fix::TicketEdit;
use pm_pycompat::pyfmt::{py_int, py_repr_str};
use std::ffi::OsString;
use std::path::PathBuf;

const STATUS_ALL: &str = "all";
pub(crate) const TASK_VALUE_NAME: &str = "이름";
pub(crate) const TICKET_VALUE_NAME: &str = "T-NNNN";
pub(crate) const SLOT_VALUE_NAME: &str = "N";
const USER_VALUE_NAME: &str = "USER";
/// `new --estimate` 의 가능한 값과 기본값.
const ESTIMATE_VALUES: [&str; 3] = ["small", "medium", "large"];
const ESTIMATE_DEFAULT: &str = "small";
/// `new --tier` 의 기본값.
const TIER_DEFAULT: &str = "normal";
const DESIGN_VALUE_NAME: &str = "값";
const USER_ACK_VALUE_NAME: &str = "<prefix>";
/// `cluster new|show` 의 이름 위치 인자 표기.
const CLUSTER_NAME_VALUE: &str = "<ticket-group>";

pub struct ListArgs {
    pub status: Option<String>,
    pub tag: Option<String>,
    pub mine: bool,
    pub all: bool,
    pub task: Option<String>,
    pub json: bool,
}

pub struct ShowArgs {
    pub id: String,
    pub links: bool,
    pub json: bool,
}

pub struct PromoteArgs {
    pub id: String,
}

/// `lint [--blocking]` — `--blocking` 은 종료 코드를 차단 종류에만 둔다.
pub struct LintArgs {
    pub blocking: bool,
}

pub struct ClaimArgs {
    pub id: String,
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub task: Option<String>,
    pub user: Option<String>,
}

pub struct CompleteArgs {
    pub id: String,
    pub tests_pass: bool,
    pub allow_missing_log: bool,
    pub allow_untested: bool,
    pub task: Option<String>,
}

pub struct BlockArgs {
    pub id: String,
    pub reason: String,
    pub task: Option<String>,
}

pub struct UnclaimArgs {
    pub id: String,
    pub takeover: bool,
    pub reason: Option<String>,
    pub task: Option<String>,
}

pub struct UnblockArgs {
    pub id: String,
    pub task: Option<String>,
}

pub struct NewArgs {
    pub title: String,
    pub touches: Option<String>,
    pub depends: Option<String>,
    pub tag: Option<String>,
    pub estimate: String,
    pub design: Option<String>,
    pub tier: String,
    pub prefix: Option<String>,
    pub user_ack: Option<String>,
    pub user: Option<String>,
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub task: Option<String>,
}

pub struct PromoteScopeArgs {
    pub file: String,
    pub to: String,
}

pub enum IdeaCommand {
    List { status: Option<String>, tag: Option<String> },
    New { title: String, text: Option<String>, tag: Option<String> },
    Promote { id: String },
    Kill { id: String },
}

pub struct ReidArgs {
    pub pairs: Vec<String>,
    pub user_ack: Option<String>,
    pub dry_run: bool,
    pub json: bool,
}

pub enum PrefixCommand {
    List,
    Rename { src: String, dst: String, user_ack: Option<String>, dry_run: bool, json: bool },
    Strip { prefix: String, dry_run: bool, json: bool },
    Merge { sources: Vec<String>, into: String, user_ack: Option<String>, reorder_chronological: bool, dry_run: bool, json: bool },
    Delete { prefix: String, dry_run: bool, json: bool },
}

/// `cluster new` 의 인자.
pub struct ClusterNewArgs {
    pub name: String,
    pub tickets: String,
    pub spike: Option<String>,
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub task: Option<String>,
}

pub enum ClusterCommand {
    New(ClusterNewArgs),
    Show { name: String },
}

pub struct SectionAddArgs {
    pub id: String,
    pub role: String,
    pub label: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegressionAction {
    Run,
    Check,
}

pub struct RegressionArgs {
    pub action: RegressionAction,
    pub after_failure: Option<String>,
    pub cwd: Option<String>,
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub task: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveTestAction {
    Record,
    Check,
}

pub struct LiveTestArgs {
    pub action: LiveTestAction,
    pub rev: Option<String>,
    pub cwd: Option<String>,
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub task: Option<String>,
}

pub enum BoardCommand {
    List(ListArgs),
    Show(ShowArgs),
    Claim(ClaimArgs),
    Complete(CompleteArgs),
    Edit(Box<EditArgs>),
    Discard(DiscardArgs),
    Reopen(ReopenArgs),
    Block(BlockArgs),
    Unclaim(UnclaimArgs),
    Unblock(UnblockArgs),
    New(NewArgs),
    Promote(PromoteArgs),
    PromoteScope(PromoteScopeArgs),
    Idea(IdeaCommand),
    Reid(ReidArgs),
    Prefix(PrefixCommand),
    Lint(LintArgs),
    Refresh,
    Init(InitArgs),
    Cluster(ClusterCommand),
    Review(ReviewCommand),
    SectionAdd(SectionAddArgs),
    Regression(RegressionArgs),
    LiveTest(LiveTestArgs),
    VerifiedAtRepin(RepinArgs),
}

/// `verified-at-repin --repo self|upstream [--sha S] [--page P]... [--dry-run]` (R5-02). `--page` 를 하나도 주지 않으면 None(전체).
pub struct RepinArgs {
    pub repo: String,
    pub sha: Option<String>,
    pub pages: Option<Vec<String>>,
    pub dry_run: bool,
}

/// `init` — 값 인자 일곱(Python `board_cmd` 의 init 파서).
pub struct InitArgs {
    pub prefix: Option<String>,
    pub user_ack: Option<String>,
    pub area: Option<String>,
    pub owner: Option<String>,
    pub user: Option<String>,
    pub repo: Option<String>,
    pub task: Option<String>,
}

impl BoardCommand {
    /// Python `_resolved_subcommand` 의 이름(분류 표의 키).
    pub fn name(&self) -> &'static str {
        match self {
            BoardCommand::List(_) => "list",
            BoardCommand::Show(_) => "show",
            BoardCommand::Claim(_) => "claim",
            BoardCommand::Complete(_) => "complete",
            BoardCommand::Edit(_) => "edit",
            BoardCommand::Discard(_) => "discard",
            BoardCommand::Reopen(_) => "reopen",
            BoardCommand::Block(_) => "block",
            BoardCommand::Unclaim(_) => "unclaim",
            BoardCommand::Unblock(_) => "unblock",
            BoardCommand::New(_) => "new",
            BoardCommand::Promote(_) => "promote",
            BoardCommand::PromoteScope(_) => "promote-scope",
            BoardCommand::Idea(IdeaCommand::List { .. }) => "idea list",
            BoardCommand::Idea(IdeaCommand::New { .. }) => "idea new",
            BoardCommand::Idea(IdeaCommand::Promote { .. }) => "idea promote",
            BoardCommand::Idea(IdeaCommand::Kill { .. }) => "idea kill",
            BoardCommand::Reid(_) => "reid",
            BoardCommand::Prefix(PrefixCommand::List) => "prefix list",
            BoardCommand::Prefix(PrefixCommand::Rename { .. }) => "prefix rename",
            BoardCommand::Prefix(PrefixCommand::Strip { .. }) => "prefix strip",
            BoardCommand::Prefix(PrefixCommand::Merge { .. }) => "prefix merge",
            BoardCommand::Prefix(PrefixCommand::Delete { .. }) => "prefix delete",
            BoardCommand::Lint(_) => "lint",
            BoardCommand::Refresh => "refresh",
            BoardCommand::Init(_) => "init",
            BoardCommand::Cluster(ClusterCommand::New(_)) => "cluster new",
            BoardCommand::Cluster(ClusterCommand::Show { .. }) => "cluster show",
            BoardCommand::Review(ReviewCommand::DispositionTemplate { .. }) => "review disposition-template",
            BoardCommand::Review(ReviewCommand::Accepted { .. }) => "review accepted",
            BoardCommand::Review(ReviewCommand::VerifyTemplate { .. }) => "review verify-template",
            BoardCommand::Review(ReviewCommand::Resolve { .. }) => "review resolve",
            BoardCommand::SectionAdd(_) => "section-add",
            BoardCommand::Regression(_) => "regression",
            BoardCommand::LiveTest(_) => "live-test",
            BoardCommand::VerifiedAtRepin(_) => "verified-at-repin",
        }
    }
}

/// 최상위 명령. `Help` 는 하위 동작이 빠진 `pm config repo`·`worktree`·`task`·`task todo`·`upstream`(0)이다.
pub enum PmCommand {
    Board(BoardCommand),
    /// `pm bootstrap --task <이름> [--json] [--force]`.
    Bootstrap(crate::bootstrap::BootstrapArgs),
    Config(ConfigCommand),
    /// `pm hook git pre-push|pre-commit|home-pre-push` — git 이 부르는 짧은 훅 파일의 판정(R7-06).
    Hook(crate::hook_git::HookCommand),
    Worktree(WorktreeCommand),
    /// `pm local-conf --keys [--json]` — 홈 밖에서도 돈다. JSON 만 홈의 모듈을 더한다.
    LocalConf { json: bool },
    /// `pm handoff` — 세션 종료 핸드오프.
    Handoff(crate::handoff::HandoffArgs),
    /// `pm log add|tail|archive` (R5-02).
    Log(crate::log::LogCommand),
    /// `pm adr new|edit|discard`.
    Adr(crate::adr::AdrCommand),
    /// `pm spike new|seal` — 설계 조사.
    Spike(crate::spike::SpikeCommand),
    /// `pm domain list|affected|capture|lint` (R5-02).
    Domain(crate::domain::DomainCommand),
    /// `pm session …` — 역할 세션(ADR-0116).
    Session(crate::session_cmd::SessionCommand),
    /// `pm undo [<커밋>]` — 고치는 명령이 한 것을 되돌린다(T-1210).
    Undo(UndoArgs),
    /// `pm release …` — 릴리즈(ADR-0117).
    Release(crate::release_cmd::ReleaseCommand),
    /// `pm finish` — 묶음 종결(R4-13).
    Finish(crate::ticket_finish::FinishArgs),
    /// `pm update [--to vX.Y.Z | --from <checkout> | --finish] [--dry-run] [--changes]` — 실행 파일 받기·교체(R6-07)와 출하본으로 홈
    /// 맞추기(R6-06).
    Update(pm_infra::engine_update::EngineUpdateOptions),
    /// `pm import (--new|--into) <대상> […]` — 이 실행 파일의 출하본을 새 홈·있는 프로젝트에 깐다(R6-05). 홈을 찾지 않는다.
    Import(Box<crate::import_cli::ImportArgs>),
    /// 하위 명령이 빠진 `pm config` — 표준 입력·출력이 모두 단말이면 콘솔(R6-07 설계 11.2절), 아니면 이 도움말과 1(홈을 찾기 전).
    ConfigBare { help: String },
    Help { text: String, exit: Exit },
    /// `pm clean-tmp <경로>…` — 홈과 그 슬롯의 임시 폴더 아래만 지운다(T-1164).
    CleanTmp(Vec<PathBuf>),
    /// `pm desktop` — 이 pm 과 같은 빌드의 데스크톱 앱을 띄운다(T-1182, 인자 없음). 홈을 찾지 않는다.
    Desktop,
}

impl PmCommand {
    /// 명령 갈래(T-1181 표 S1-1) — 그대로: 갱신·설치·키 표·도움말·`config status`(자기 흐름이 기록을 다룬다)·데스크톱 앱·관리자 앱이 화면을 열어 둔
    /// 동안 스스로 부르는 조회(`session list`, `config delegate models`. 보기만 해도 프로젝트를 고치고 커밋하지 않게 한다). 훅: 하네스 설정·
    /// 플러그인·git 훅이 부르는 명령의 닫힌 목록(T-1162, 사용자 결정 2026-12-16). 맞춤: 나머지 전부(인자 없는 `pm config` 콘솔 포함).
    pub fn branch(&self) -> CommandBranch {
        match self {
            PmCommand::Update(_)
            | PmCommand::Config(ConfigCommand::Update(_) | ConfigCommand::Status { .. } | ConfigCommand::DelegateModels { .. })
            | PmCommand::Session(crate::session_cmd::SessionCommand::List { .. })
            | PmCommand::Help { .. }
            | PmCommand::LocalConf { .. }
            | PmCommand::Import(_)
            | PmCommand::Desktop => CommandBranch::Plain,
            PmCommand::Hook(_) => CommandBranch::Hook,
            _ => CommandBranch::Sync,
        }
    }
}

/// 해석 결과 — 뿌리의 `--home` 과 최상위 명령.
pub struct Invocation {
    pub home: Option<PathBuf>,
    pub command: PmCommand,
}

fn status_values() -> Vec<&'static str> {
    STATUS_DIRS.iter().copied().chain([STATUS_ALL]).collect()
}

/// Python `type=int` — 읽지 못하면 argparse 와 같은 뜻의 값 오류(종료 코드 2).
pub(crate) fn slot_value(text: &str) -> Result<i64, String> {
    py_int(text).ok_or_else(|| format!("invalid int value: {}", py_repr_str(text)))
}

/// 값을 받는 인자 — `-` 로 시작하는 수를 값으로 받는다.
pub(crate) fn value(id: &'static str) -> Arg {
    Arg::new(id).allow_negative_numbers(true)
}

fn ticket_id() -> Arg {
    value("id").value_name(TICKET_VALUE_NAME).required(true).help("티켓 번호. 예: T-0012, T-pay-0012")
}

/// `add_task_arg` — 정체성 `--task`.
fn task() -> Arg {
    value("task").long("task").value_name(TASK_VALUE_NAME).help("명령을 부르는 task")
}

pub(crate) fn flag(id: &'static str, long: &'static str) -> Arg {
    Arg::new(id).long(long).action(ArgAction::SetTrue)
}

fn reason(required: bool) -> Arg {
    value("reason").long("reason").required(required).help("까닭. 티켓에 남는다")
}

/// 티켓 번호 하나. 번호가 아닌 낱말은 해석 오류다.
fn ticket_number(text: &str) -> Result<String, String> {
    if is_valid_ticket_id(text) { Ok(text.to_string()) } else { Err(format!("{text} 는 티켓 번호가 아니다. 예: T-0012, T-pay-0012")) }
}

/// 쉼표로 나눈 티켓 번호들.
fn ticket_list(text: &str) -> Result<ListEdit, String> {
    let ids = words(text);
    if ids.is_empty() {
        return Err("티켓 번호가 없다".to_string());
    }
    ids.iter().map(|id| ticket_number(id)).collect::<Result<Vec<_>, _>>().map(ListEdit::Set)
}

fn ticket_ids(help: &'static str) -> Arg {
    Arg::new("ids").value_name(TICKET_VALUE_NAME).required(true).num_args(1..).action(ArgAction::Append).value_parser(ticket_number).help(help)
}

/// 비지 않은 한 줄.
pub(crate) fn one_line(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() || text.contains(['\n', '\r']) { Err("비지 않은 한 줄로 적는다".to_string()) } else { Ok(text.to_string()) }
}

/// 비지 않은 까닭.
pub(crate) fn fix_reason() -> Arg {
    let filled = |text: &str| if text.trim().is_empty() { Err("까닭을 적는다".to_string()) } else { Ok(text.trim().to_string()) };
    reason(true).value_parser(filled)
}

/// 더하고 빼는 목록 값을 받는 옵션. 뺄 값은 `-` 로 시작하므로 그것도 값으로 받되, 다음 옵션은 삼키지 않는다.
pub(crate) fn list_option(id: &'static str, option: &'static str, help: &'static str) -> Arg {
    let read = move |text: &str| {
        if text.starts_with("--") {
            return Err(format!("{option} 의 값이 없다"));
        }
        list_edit(option, text)
    };
    Arg::new(id).long(&option[2..]).value_name("a,b|+a,-b|none").allow_hyphen_values(true).value_parser(read).help(help)
}

fn edit_command() -> Command {
    Command::new("edit")
        .about("만든 티켓의 제목, task, 선행 티켓, 고칠 파일, 태그, 난이도, 묶음을 고친다.")
        .arg(ticket_ids("고칠 티켓. 여럿이면 띄어 적는다"))
        .arg(value("title").long("title").value_parser(one_line).help("새 제목. 파일 이름과 그 이름을 적은 글도 함께 바뀐다. 티켓이 하나일 때만 준다"))
        .arg(value("move_to").long("move-to").value_name("task").value_parser(one_line).help("옮길 task. 다른 묶음에 남는 멤버가 있으면 그 묶음에서 뺀다"))
        .arg(list_option("depends", "--depends", "먼저 끝나야 하는 티켓. `a,b` 는 통째로 바꾸고, `+a,-b` 는 더하고 빼고, `none` 은 모두 지운다"))
        .arg(list_option("touches", "--touches", "고칠 파일이나 폴더. 값의 꼴은 `--depends` 와 같다"))
        .arg(list_option("tag", "--tag", "태그. 값의 꼴은 `--depends` 와 같다"))
        .arg(value("tier").long("tier").value_parser(TICKET_TIERS).help("난이도. 맡을 세션과 모델을 정한다. pm-direct 는 PM 이 직접 고치는 작은 일"))
        .arg(value("design").long("design").value_parser([DESIGN_REQUIRED, DESIGN_NA]).help("구현 앞에 설계를 거치는가"))
        .arg(value("estimate").long("estimate").value_parser(ESTIMATE_VALUES).help("크기"))
        .arg(value("cluster").long("cluster").value_name("묶음|none").value_parser(one_line).help("넣을 묶음. 다른 묶음에 있으면 거기서 뺀다. none 이면 빼기만 한다"))
        .arg(dry_run())
        .arg(fix_json_flag())
}

fn board_subcommands() -> Vec<Command> {
    let list = Command::new("list")
        .about("티켓을 보인다. 끝난 것과 버린 것은 `--status` 를 줄 때만 보인다.")
        .arg(value("status").long("status").value_parser(status_values()).help("이 상태의 것만. 없으면 draft, open, claimed, blocked"))
        .arg(value("tag").long("tag").value_name("TAG").help("이 태그가 있는 것만"))
        .arg(flag("mine", "mine").help("이 사용자가 내거나 잡은 것만"))
        .arg(flag("all", "all").help("다른 사람과 다른 task 의 것도"))
        .arg(task().help("이 task 의 것만. 잡기 전에는 만든 task, 잡은 뒤에는 잡은 task 로 본다"))
        .arg(fix_json_flag());
    let show = Command::new("show")
        .about("티켓의 본문, 라운드, 리뷰의 판정과 이어진 티켓을 보인다.")
        .arg(ticket_id())
        .arg(flag("links", "links").help("이 티켓이 적은 티켓과, 이 티켓을 적은 글의 자리도 보인다"))
        .arg(fix_json_flag());
    // `add_identity_args` — `--repo`·`--slot`·`--task`(폴더를 고르는 실행 명령).
    let claim = Command::new("claim")
        .about("열린 티켓을 이 task 의 것으로 잡는다. 맡길 때는 `pm session assign` 이 함께 잡는다.")
        .arg(ticket_id())
        .arg(value("repo").long("repo").value_name(TASK_VALUE_NAME).help("저장소 이름. task 의 작업 폴더가 둘 이상일 때 준다"))
        .arg(value("slot").long("slot").value_name(SLOT_VALUE_NAME).value_parser(slot_value).help("작업 폴더 `work/<저장소>_<N>` 의 번호 N. `--repo` 와 함께 준다"))
        .arg(task())
        .arg(value("user").long("user").value_name(USER_VALUE_NAME).help("적을 사람. 없으면 `local.conf` 의 `identity.user`, 그것도 없으면 git 의 메일"))
        .mut_arg("task", |task| task.help("명령을 부르는 task. 꼭 준다"));
    let complete = Command::new("complete")
        .about("잡은 티켓 하나를 끝난 것으로 옮긴다. 묶음의 티켓은 `pm finish --cluster` 가 옮긴다.")
        .arg(ticket_id())
        .arg(flag("tests_pass", "tests-pass").help("시험이 통과한 것을 확인했다. 이것이나 `--allow-untested` 를 꼭 준다"))
        .arg(flag("allow_missing_log", "allow-missing-log").help("log 에 이 티켓의 항목이 없어도 끝낸다"))
        .arg(flag("allow_untested", "allow-untested").help("시험할 것이 없는 티켓이다. 이것이나 `--tests-pass` 를 꼭 준다"))
        // 묶음 종결이 붙이는 연결 확인 — 도움말에서 감춘다(Python `help=argparse.SUPPRESS`).
        .arg(task());
    let discard = Command::new("discard")
        .about("하지 않을 티켓을 까닭과 함께 닫는다. 끝난 티켓은 먼저 `pm board reopen` 으로 연다.")
        .arg(ticket_ids("버릴 티켓. 여럿이면 띄어 적는다"))
        .arg(fix_reason())
        .arg(value("into").long("into").value_name("T-NNNN,…").value_parser(ticket_list).help("이 일을 이어받은 티켓. 버리는 티켓을 기다리던 티켓이 이것을 기다린다. 없으면 기다리지 않게 한다"))
        .arg(dry_run())
        .arg(fix_json_flag());
    let reopen = Command::new("reopen")
        .about("끝났거나 버린 티켓을 다시 연다. 잘못 버린 것을 그대로 되돌리려면 `pm undo`.")
        .arg(ticket_ids("다시 열 티켓. 여럿이면 띄어 적는다"))
        .arg(fix_reason())
        .arg(dry_run())
        .arg(fix_json_flag());
    let block = Command::new("block").about("열렸거나 잡은 티켓을 막힌 것으로 표시한다.").arg(ticket_id()).arg(reason(true)).arg(task());
    let unclaim = Command::new("unclaim").about("잡은 티켓을 놓는다.").arg(ticket_id()).arg(flag("takeover", "takeover").help("다른 task 가 잡은 것을 푼다. `--task` 와 `--reason` 을 함께 준다")).arg(reason(false).help("까닭. `--takeover` 일 때 티켓에 남는다")).arg(task());
    let unblock = Command::new("unblock").about("막힌 티켓을 푼다. 잡은 사람이 있으면 잡은 상태로, 없으면 열린 상태로 돌아간다.").arg(ticket_id()).arg(task());
    let mut commands = vec![list, show, edit_command(), claim, complete, discard, reopen, block, unclaim, unblock];
    commands.extend(r210_subcommands());
    // R2-12 — `lint [--blocking]`, `refresh`(인자 없음).
    commands.push(Command::new("lint").about("티켓, 기록, 문서를 검사한다. 문제가 있으면 1 로 끝난다.").arg(flag("blocking", "blocking").help("push 를 막는 문제가 있을 때만 1 로 끝난다")));
    commands.push(Command::new("refresh").about("대시보드(`board.md`)를 지금 티켓으로 다시 쓴다."));
    // R3-06 — `init` 의 값 인자 일곱.
    commands.push(init_command());
    commands.extend(r404_subcommands());
    commands.push(repin_subcommand());
    commands
}

/// R5-02 하위 명령 — `verified-at-repin`(Python `board_cmd` 의 파서 12줄, `--page` 는 되풀이).
fn repin_subcommand() -> Command {
    Command::new("verified-at-repin")
        .about("문서가 지금 코드와 맞는 것을 확인한 커밋(`verified_at`)을 다시 적는다.")
        .arg(value("repo").long("repo").required(true).value_parser(["self", "upstream"]).help("문서가 따르는 코드. self 는 PM 홈, upstream 은 `local.conf` 의 `upstream.path`"))
        .arg(value("sha").long("sha").help("적을 커밋. 없으면 그 저장소의 HEAD"))
        .arg(value("pages").long("page").value_name("REPO_RELATIVE_PATH").action(ArgAction::Append).help("바꿀 문서(되풀이). 없으면 `architecture.md`, `status.md` 와 코드를 적은 문서 모두"))
        .arg(dry_run())
}

/// `add_identity_args` — 폴더를 고르는 `--repo`·`--slot`·`--task`.
fn identity_args(command: Command) -> Command {
    command
        .arg(value("repo").long("repo").value_name(TASK_VALUE_NAME).help("저장소 이름. task 의 작업 폴더가 둘 이상일 때 준다"))
        .arg(value("slot").long("slot").value_name(SLOT_VALUE_NAME).value_parser(slot_value).help("작업 폴더 `work/<저장소>_<N>` 의 번호 N. `--repo` 와 함께 준다"))
        .arg(task())
}

/// R4-04 하위 명령. 묶음(`cluster new|show`), 리뷰의 판정(`review`), 라운드 자리(`section-add`), 전체 시험(`regression run|check`), 실제 환경 시험
/// (`live-test record|check`).
fn r404_subcommands() -> Vec<Command> {
    // 추가 리뷰의 라운드는 1.x 가 만들었다. 읽기만 한다.
    let roles: Vec<&str> = ROLE_LABELS.iter().map(|(role, _)| *role).filter(|role| *role != ADDITIONAL_REVIEWER_ROLE).collect();
    let cluster = group(
        "cluster",
        vec![
            identity_args(
                Command::new("new")
                    .about("티켓들을 묶고 그 묶음의 브랜치를 만든다.")
                    .arg(value("name").value_name(CLUSTER_NAME_VALUE).required(true).help("묶음 이름. 앞에 `C-` 가 붙는다"))
                    .arg(value("tickets").long("tickets").value_name("T-...,T-...").required(true).help("묶을 티켓. 여럿이면 쉼표로 나눈다"))
                    .arg(value("spike").long("spike").value_name("경로").help("근거가 되는 조사 문서의 경로")),
            )
            .mut_arg("task", |task| task.help("명령을 부르는 task. 꼭 준다")),
            Command::new("show").about("묶음의 브랜치와 티켓마다의 상태를 보인다.").arg(value("name").value_name(CLUSTER_NAME_VALUE).required(true).help("묶음 이름. 앞의 `C-` 는 빼도 된다")),
        ],
    )
    .about("함께 리뷰하고 합칠 티켓의 묶음을 만들고 본다.");
    let section_add = Command::new("section-add")
        .about("티켓에 빈 라운드 파일을 만든다. 세션에 맡길 때는 `pm session assign` 이 만든다.")
        .arg(ticket_id())
        .arg(value("role").long("role").required(true).value_parser(roles).help("라운드를 쓸 역할"))
        .arg(value("label").long("label").help("라운드 제목에 적을 이름. 없으면 역할의 이름"));
    let regression = identity_args(
        Command::new("regression")
            .about("전체 시험을 돌리거나 그 기록을 본다. 통과한 내용은 다시 돌리지 않는다.")
            .arg(value("action").required(true).value_parser(["run", "check"]).help("run 은 통과한 기록이 없을 때 돌린다. check 는 기록만 보고, 통과가 아니면 1 로 끝난다. 시험 없는 저장소는 0"))
            .arg(value("after_failure").long("after-failure").value_name("까닭").help("실패한 내용을 다시 돌리는 까닭. QA 세션과 사용자의 터미널만 적는다"))
            .arg(value("cwd").long("cwd").help("시험할 폴더. 없으면 이 세션이 맡은 작업 폴더, 그것도 없으면 PM 홈")),
    );
    let live_test = identity_args(
        Command::new("live-test")
            .about("실제 환경 시험을 돌리거나 그 기록을 본다. 돌리려면 사용자의 허락이 있어야 한다.")
            .arg(value("action").required(true).value_parser(["record", "check"]).help("record 는 시험을 돌리고 적는다. check 는 모두 통과한 기록이 없으면 1 로 끝난다"))
            .arg(value("rev").long("rev").help("check 가 볼 커밋. 없으면 그 폴더의 HEAD"))
            .arg(value("cwd").long("cwd").help("시험할 폴더. 없으면 이 세션이 맡은 작업 폴더, 그것도 없으면 PM 홈")),
    );
    vec![cluster, review_command(), section_add, regression.mut_arg("task", |task| task.help("이 task 의 작업 폴더를 시험한다. `--cwd` 와 함께 주지 않는다")), live_test.mut_arg("task", |task| task.help("이 task 의 작업 폴더를 시험한다. `--cwd` 와 함께 주지 않는다"))]
}

/// 기계 입력 진입인 `pm hook` 갈래(git 훅 `hook git` 은 사람 출력이다).
const MACHINE_HOOK_GROUPS: [&str; 4] = ["claude", "codex", "opencode", "agy"];

/// 기계 입력 진입인가 — 뿌리 `--home <값>`·`--home=<값>` 을 건너뛴 첫 하위 명령이 `hook claude|codex|opencode|agy` 이면 참. 참이면 실행 파일은 콘솔 판정·안내 줄 없는 UTF-8 출력기(`Out::plain`)를 쓴다.
pub fn machine_entry(argv: &[OsString]) -> bool {
    let mut words = argv.iter().skip(1).map(|word| word.to_str().unwrap_or_default());
    let first = loop {
        match words.next() {
            Some("--home") => {
                words.next();
            }
            Some(word) if word.starts_with("--home=") => {}
            other => break other,
        }
    };
    let second = words.next().unwrap_or_default();
    match first {
        Some("hook") => MACHINE_HOOK_GROUPS.contains(&second),
        _ => false,
    }
}

/// R4-04 하위 명령의 해석 값.
fn parse_r404(name: &str, m: &ArgMatches) -> Option<BoardCommand> {
    let slot = || m.get_one::<i64>("slot").copied();
    Some(match name {
        "cluster" => {
            let (leaf, m) = m.subcommand().expect("cluster 의 하위 명령은 필수");
            BoardCommand::Cluster(match leaf {
                "new" => ClusterCommand::New(ClusterNewArgs {
                    name: required(m, "name"),
                    tickets: required(m, "tickets"),
                    spike: text(m, "spike"),
                    repo: text(m, "repo"),
                    slot: m.get_one::<i64>("slot").copied(),
                    task: text(m, "task"),
                }),
                "show" => ClusterCommand::Show { name: required(m, "name") },
                other => unreachable!("정의하지 않은 cluster 하위 명령: {other}"),
            })
        }
        "review" => BoardCommand::Review(parse_review(m)),
        "section-add" => BoardCommand::SectionAdd(SectionAddArgs { id: required(m, "id"), role: required(m, "role"), label: text(m, "label") }),
        "regression" => BoardCommand::Regression(RegressionArgs {
            action: if required(m, "action") == "run" { RegressionAction::Run } else { RegressionAction::Check },
            after_failure: text(m, "after_failure"),
            cwd: text(m, "cwd"),
            repo: text(m, "repo"),
            slot: slot(),
            task: text(m, "task"),
        }),
        "live-test" => BoardCommand::LiveTest(LiveTestArgs {
            action: if required(m, "action") == "record" { LiveTestAction::Record } else { LiveTestAction::Check },
            rev: text(m, "rev"),
            cwd: text(m, "cwd"),
            repo: text(m, "repo"),
            slot: slot(),
            task: text(m, "task"),
        }),
        _ => return None,
    })
}

/// `init` 의 값 인자 일곱(R3-06). `pm board init` 과 `pm config init`(R6-02)이 같은 정의를 쓴다.
pub(crate) fn init_command() -> Command {
    Command::new("init")
        .about("이 PC 의 프로젝트 폴더를 쓸 수 있게 갖춘다(저장소 등록, `local.conf`, push 훅).")
        .arg(value("prefix").long("prefix").help("새로 등록할 티켓 접두"))
        .arg(user_ack())
        .arg(value("area").long("area").help("그 접두가 맡는 분야. 새 접두에 필요하다"))
        .arg(value("owner").long("owner").help("등록한 쪽으로 적을 이름. 없으면 `--task`"))
        .arg(value("user").long("user").value_name(USER_VALUE_NAME).help("적을 사람. 없으면 `local.conf` 의 `identity.user`, 그것도 없으면 git 의 메일"))
        .arg(value("repo").long("repo").value_name(TASK_VALUE_NAME).help("등록할 저장소 이름. 없으면 이 폴더의 이름"))
        .arg(task())
}

/// `init` 의 해석 값.
pub(crate) fn init_args(m: &ArgMatches) -> InitArgs {
    InitArgs {
        prefix: text(m, "prefix"),
        user_ack: text(m, "user_ack"),
        area: text(m, "area"),
        owner: text(m, "owner"),
        user: text(m, "user"),
        repo: text(m, "repo"),
        task: text(m, "task"),
    }
}

fn user_ack() -> Arg {
    value("user_ack").long("user-ack").value_name(USER_ACK_VALUE_NAME).help("사용자가 허락한 새 접두. 값은 그 접두 그대로다")
}

fn dry_run() -> Arg {
    flag("dry_run", "dry-run").help("바꾸지 않고 무엇을 할지만 보인다")
}

/// 안쪽 하위 명령이 필수인 묶음(`idea`·`prefix`) — 도움말 하위 명령은 끈다.
pub(crate) fn group(name: &'static str, subcommands: Vec<Command>) -> Command {
    Command::new(name).subcommand_required(true).disable_help_subcommand(true).subcommands(subcommands)
}

/// R2-10 하위 명령 — 만들기(`new`·`promote`·`promote-scope`), idea, 접두(`reid`·`prefix`).
fn r210_subcommands() -> Vec<Command> {
    let new = Command::new("new")
        .about("티켓을 만들어 원격까지 올린다. 빈 절이 있으면 초안으로 둔다.")
        .after_help("고르는 기준:\n  --tier    여러 모듈에 걸치거나 파서, 권한, 기록의 꼴을 바꾸면 hard. PM 이 맡기지 않고 바로 고칠 일이면 pm-direct\n  --design  모듈끼리 주고받는 것(함수, 명령, 파일의 꼴)이 바뀌면 required\n  --prefix  번호를 따로 셀 분야가 있을 때만")
        .arg(value("title").required(true).help("제목 한 줄"))
        .arg(value("touches").long("touches").help("고칠 파일이나 폴더. 여럿이면 쉼표로 나눈다"))
        .arg(value("depends").long("depends").help("먼저 끝나야 하는 티켓. 여럿이면 쉼표로 나눈다"))
        .arg(value("tag").long("tag").help("태그. 여럿이면 쉼표로 나눈다"))
        .arg(value("estimate").long("estimate").value_parser(ESTIMATE_VALUES).default_value(ESTIMATE_DEFAULT).help("크기. large 면 `--design` 이 없을 때 required 가 된다"))
        .arg(value("tier").long("tier").value_parser(TICKET_TIERS).default_value(TIER_DEFAULT).help("난이도. 맡을 세션과 모델을 정한다"))
        .arg(value("design").long("design").value_name(DESIGN_VALUE_NAME).help("구현 앞에 설계를 거치는가. required 나 n/a"))
        .arg(value("prefix").long("prefix").help("이 티켓의 접두. 없으면 task 의 접두"))
        .arg(user_ack())
        .arg(value("user").long("user").help("적을 사람. 없으면 `local.conf` 의 `identity.user`, 그것도 없으면 git 의 메일"))
        .arg(value("repo").long("repo").value_name(TASK_VALUE_NAME).help("저장소 이름. task 의 작업 폴더가 둘 이상일 때 준다"))
        .arg(value("slot").long("slot").value_name(SLOT_VALUE_NAME).value_parser(slot_value).help("작업 폴더 `work/<저장소>_<N>` 의 번호 N. `--repo` 와 함께 준다"))
        .arg(task());
    let promote = Command::new("promote").about("초안의 본문을 확인하고 연다. 맡길 때는 `pm session assign` 이 함께 한다.").arg(ticket_id());
    let promote_scope = Command::new("promote-scope")
        .about("결정 기록이나 사양 문서가 어느 저장소의 것인지(`family_scope`)를 바꾼다.")
        .arg(value("file").required(true).help("`decisions/` 나 `specs/` 의 문서"))
        .arg(value("to").long("to").required(true).help("shared 는 모든 저장소의 것. 한 저장소의 것이면 그 접두"));
    let idea = group(
        "idea",
        vec![
            Command::new("list")
                .about("아이디어를 보인다.")
                .arg(value("status").long("status").value_parser(IDEA_STATUS_DIRS).help("이 상태의 것만. 없으면 모두"))
                .arg(value("tag").long("tag").help("이 태그가 있는 것만")),
            Command::new("new")
                .about("아이디어를 적는다.")
                .arg(value("title").required(true).help("제목 한 줄"))
                .arg(value("text").value_name("글").allow_hyphen_values(true).help("무엇을 하려는가, 왜 끌리는가, 정하지 못한 것. `-` 면 표준 입력에서 읽는다"))
                .arg(value("tag").long("tag").help("태그. 여럿이면 쉼표로 나눈다")),
            Command::new("promote").about("하기로 한 아이디어를 옮긴다. 티켓은 따로 만든다.").arg(value("id").required(true).help("아이디어 번호. 예: 0003")),
            Command::new("kill").about("하지 않기로 한 아이디어를 옮긴다.").arg(value("id").required(true).help("아이디어 번호. 예: 0003")),
        ],
    )
    .about("할지 말지 정하지 않은 생각을 적어 둔다.");
    let reid = Command::new("reid")
        .about("티켓의 번호를 바꾸고, 그 번호를 적은 곳을 모두 고친다.")
        .arg(
            value("pairs")
                .value_name("지금 번호=새 번호")
                .required(true)
                .num_args(1..)
                .action(ArgAction::Append)
                .help("지금 번호=새 번호. 여럿이면 띄어 적는다. 예: T-0012=T-0112, T-0012..T-0014=T-0112, T-0012=T-0015 T-0015=T-0012"),
        )
        .arg(user_ack().help("새 접두가 생길 때 사용자가 확인한 그 접두"))
        .arg(dry_run_flag())
        .arg(json_flag());
    let prefix = group(
        "prefix",
        vec![
            Command::new("list").about("접두마다의 티켓 수와 번호를 보인다."),
            Command::new("rename")
                .about("번호는 그대로 두고 접두만 바꾼다.")
                .arg(value("src").required(true).help("지금 접두. 접두가 없는 티켓은 none"))
                .arg(value("dst").required(true).help("새 접두. none 이면 접두를 없앤다"))
                .arg(user_ack())
                .arg(dry_run_flag())
                .arg(json_flag()),
            Command::new("strip").about("접두를 없앤다. 번호는 그대로다.").arg(value("prefix").required(true).help("없앨 접두")).arg(dry_run_flag()).arg(json_flag()),
            Command::new("merge")
                .about("여러 접두의 티켓을 만든 차례대로 한 접두로 옮기고 번호를 다시 매긴다.")
                .arg(value("sources").required(true).num_args(1..).action(ArgAction::Append).help("옮길 접두. 여럿이면 띄어 적는다"))
                .arg(value("into").long("into").required(true).help("받는 접두"))
                .arg(user_ack())
                .arg(flag("reorder_chronological", "reorder-chronological").help("받는 접두에 있던 티켓까지 만든 차례로 번호를 모두 다시 매긴다"))
                .arg(dry_run_flag())
                .arg(json_flag()),
            Command::new("delete").about("티켓이 없는 접두의 등록을 지운다.").arg(value("prefix").required(true).help("지울 접두")).arg(dry_run_flag()).arg(json_flag()),
        ],
    )
    .about("티켓 번호의 접두(`T-pay-0012` 의 `pay`)를 보고 바꾼다.");
    vec![new.mut_arg("task", |task| task.help("명령을 부르는 task. 꼭 준다")), promote, promote_scope, idea, reid, prefix]
}

/// R2-10 하위 명령의 해석 값.
fn parse_r210(name: &str, m: &ArgMatches) -> Option<BoardCommand> {
    let id = || required(m, "id");
    Some(match name {
        "new" => BoardCommand::New(NewArgs {
            title: required(m, "title"),
            touches: text(m, "touches"),
            depends: text(m, "depends"),
            tag: text(m, "tag"),
            estimate: required(m, "estimate"),
            tier: required(m, "tier"),
            design: text(m, "design"),
            prefix: text(m, "prefix"),
            user_ack: text(m, "user_ack"),
            user: text(m, "user"),
            repo: text(m, "repo"),
            slot: m.get_one::<i64>("slot").copied(),
            task: text(m, "task"),
        }),
        "promote" => BoardCommand::Promote(PromoteArgs { id: id() }),
        "promote-scope" => BoardCommand::PromoteScope(PromoteScopeArgs { file: required(m, "file"), to: required(m, "to") }),
        "idea" => {
            let (leaf, m) = m.subcommand().expect("idea 의 하위 명령은 필수");
            BoardCommand::Idea(match leaf {
                "list" => IdeaCommand::List { status: text(m, "status"), tag: text(m, "tag") },
                "new" => IdeaCommand::New { title: required(m, "title"), text: text(m, "text"), tag: text(m, "tag") },
                "promote" => IdeaCommand::Promote { id: required(m, "id") },
                "kill" => IdeaCommand::Kill { id: required(m, "id") },
                other => unreachable!("정의하지 않은 idea 하위 명령: {other}"),
            })
        }
        "reid" => BoardCommand::Reid(ReidArgs {
            pairs: m.get_many::<String>("pairs").expect("clap 이 확인한 필수 인자").cloned().collect(),
            user_ack: text(m, "user_ack"),
            dry_run: m.get_flag("dry_run"),
            json: m.get_flag("json"),
        }),
        "prefix" => {
            let (leaf, m) = m.subcommand().expect("prefix 의 하위 명령은 필수");
            BoardCommand::Prefix(match leaf {
                "list" => PrefixCommand::List,
                "rename" => PrefixCommand::Rename {
                    src: required(m, "src"),
                    dst: required(m, "dst"),
                    user_ack: text(m, "user_ack"),
                    dry_run: m.get_flag("dry_run"),
                    json: m.get_flag("json"),
                },
                "strip" => PrefixCommand::Strip { prefix: required(m, "prefix"), dry_run: m.get_flag("dry_run"), json: m.get_flag("json") },
                "merge" => PrefixCommand::Merge {
                    sources: m.get_many::<String>("sources").expect("clap 이 확인한 필수 인자").cloned().collect(),
                    into: required(m, "into"),
                    user_ack: text(m, "user_ack"),
                    reorder_chronological: m.get_flag("reorder_chronological"),
                    dry_run: m.get_flag("dry_run"),
                    json: m.get_flag("json"),
                },
                "delete" => PrefixCommand::Delete { prefix: required(m, "prefix"), dry_run: m.get_flag("dry_run"), json: m.get_flag("json") },
                other => unreachable!("정의하지 않은 prefix 하위 명령: {other}"),
            })
        }
        _ => return None,
    })
}

/// `pm --version` 의 판 글(`<판> (<커밋>)`) — clap 이 `&'static str` 을 받으므로 한 번 만들어 둔다.
fn version_text() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        let identity = crate::engine_identity();
        format!("{} ({})", identity.version, identity.commit)
    })
}

/// `pm [--home <경로>] board <하위 명령>`. `--home` 은 뿌리에만 둔다(하위 명령 안에 두면 `--h` 가 `--help` 와 모호하다).
pub fn command() -> Command {
    let board = Command::new("board").about("티켓, 묶음, 아이디어, 시험 기록을 보고 고친다.").disable_help_subcommand(true).subcommand_required(true).subcommands(board_subcommands());
    Command::new("pm")
        .bin_name("pm")
        .about("프로젝트의 티켓, 세션, 시험, 작업 폴더를 다룬다. 하위 명령 없이 부르면 이 세션의 이름과 맡은 일을 보인다.")
        .version(version_text())
        .infer_long_args(true)
        .args_override_self(true)
        .disable_help_subcommand(true)
        .arg(value("home").long("home").value_name("경로").value_parser(clap::value_parser!(PathBuf)).help("PM 홈 폴더. 없으면 지금 폴더에서 위로 올라가며 찾는다. 하위 명령 앞에 적는다"))
        .subcommand(board)
        .subcommand(config_cli::config_command())
        .subcommand(config_cli::worktree_command())
        .subcommand(config_cli::local_conf_command())
        .subcommand(crate::bootstrap::bootstrap_command())
        .subcommand(crate::handoff::handoff_command())
        .subcommand(crate::hook_git::hook_command())
        .subcommand(crate::log::log_command())
        .subcommand(crate::adr::adr_command())
        .subcommand(crate::spike::spike_command())
        .subcommand(crate::domain::domain_command())
        .subcommand(crate::ticket_finish::finish_command())
        .subcommand(crate::update::update_command())
        .subcommand(crate::import_cli::import_command())
        .subcommand(crate::clean_tmp::clean_tmp_command())
        .subcommand(crate::desktop::desktop_command())
        .subcommand(crate::session_cmd::session_command())
        .subcommand(crate::fix_cmd::undo_command())
        .subcommand(crate::release_cmd::release_command())
}

/// `argv`(실행 파일 이름 포함)를 해석한다. 해석 오류·도움말은 clap 오류로 돌려준다.
pub fn parse(argv: impl IntoIterator<Item = OsString>) -> Result<Invocation, clap::Error> {
    let argv: Vec<OsString> = argv.into_iter().collect();
    if let Some(instead) = crate::old_forms::instead(&argv) {
        return Err(clap::Error::raw(ErrorKind::InvalidSubcommand, instead + "\n"));
    }
    let matches = command().try_get_matches_from(argv)?;
    let home = matches.get_one::<PathBuf>("home").cloned();
    // 명령을 모르는 사람이나 모델이 가장 먼저 치는 것이 `pm` 이다.
    let Some((top, board)) = matches.subcommand() else {
        return Ok(Invocation { home, command: PmCommand::Session(crate::session_cmd::SessionCommand::Next) });
    };
    match top {
        "config" => return Ok(Invocation { home, command: config_cli::parse_config(board) }),
        "worktree" => return Ok(Invocation { home, command: config_cli::parse_worktree(board) }),
        "local-conf" => return Ok(Invocation { home, command: config_cli::parse_local_conf(board) }),
        "bootstrap" => return Ok(Invocation { home, command: crate::bootstrap::parse_bootstrap(board) }),
        crate::handoff::HANDOFF_COMMAND => return Ok(Invocation { home, command: PmCommand::Handoff(crate::handoff::parse_handoff(board)) }),
        "hook" => return Ok(Invocation { home, command: crate::hook_git::parse_hook(board) }),
        crate::import_cli::IMPORT_COMMAND => return Ok(Invocation { home, command: PmCommand::Import(Box::new(crate::import_cli::parse_import(board))) }),
        crate::update::UPDATE_COMMAND => return Ok(Invocation { home, command: PmCommand::Update(crate::update::parse_update(board)) }),
        crate::log::LOG_COMMAND => return Ok(Invocation { home, command: crate::log::parse_log(board) }),
        crate::adr::ADR_COMMAND => return Ok(Invocation { home, command: crate::adr::parse_adr(board)? }),
        crate::spike::SPIKE_COMMAND => return Ok(Invocation { home, command: crate::spike::parse_spike(board) }),
        crate::domain::DOMAIN_COMMAND => return Ok(Invocation { home, command: crate::domain::parse_domain(board) }),
        crate::ticket_finish::FINISH_COMMAND => return Ok(Invocation { home, command: PmCommand::Finish(crate::ticket_finish::parse_finish(board)?) }),
        crate::clean_tmp::CLEAN_TMP_COMMAND => return Ok(Invocation { home, command: PmCommand::CleanTmp(crate::clean_tmp::parse_clean_tmp(board)) }),
        crate::session_cmd::SESSION_COMMAND => return Ok(Invocation { home, command: crate::session_cmd::parse_session(board) }),
        pm_core::session_rules::RELEASE_COMMAND => return Ok(Invocation { home, command: crate::release_cmd::parse_release(board) }),
        crate::fix_cmd::UNDO_COMMAND => return Ok(Invocation { home, command: PmCommand::Undo(crate::fix_cmd::parse_undo(board)) }),
        crate::desktop::DESKTOP_COMMAND => return Ok(Invocation { home, command: PmCommand::Desktop }),
        _ => {}
    }
    let (name, m) = board.subcommand().expect("board 의 하위 명령은 필수");
    let id = || required(m, "id");
    let command = match name {
        "list" => BoardCommand::List(ListArgs {
            status: text(m, "status"),
            tag: text(m, "tag"),
            mine: m.get_flag("mine"),
            all: m.get_flag("all"),
            task: text(m, "task"),
            json: m.get_flag("json"),
        }),
        "show" => BoardCommand::Show(ShowArgs { id: id(), links: m.get_flag("links"), json: m.get_flag("json") }),
        "edit" => BoardCommand::Edit(Box::new(edit_args(m)?)),
        "claim" => BoardCommand::Claim(ClaimArgs {
            id: id(),
            repo: text(m, "repo"),
            slot: m.get_one::<i64>("slot").copied(),
            task: text(m, "task"),
            user: text(m, "user"),
        }),
        "complete" => BoardCommand::Complete(CompleteArgs {
            id: id(),
            tests_pass: m.get_flag("tests_pass"),
            allow_missing_log: m.get_flag("allow_missing_log"),
            allow_untested: m.get_flag("allow_untested"),
            task: text(m, "task"),
        }),
        "discard" => BoardCommand::Discard(DiscardArgs {
            ids: ids(m),
            into: match m.get_one::<ListEdit>("into") {
                Some(ListEdit::Set(ids)) => ids.clone(),
                _ => Vec::new(),
            },
            reason: required(m, "reason"),
            dry_run: m.get_flag("dry_run"),
            json: m.get_flag("json"),
        }),
        "reopen" => BoardCommand::Reopen(ReopenArgs { ids: ids(m), reason: required(m, "reason"), dry_run: m.get_flag("dry_run"), json: m.get_flag("json") }),
        "block" => BoardCommand::Block(BlockArgs { id: id(), reason: required(m, "reason"), task: text(m, "task") }),
        "unclaim" => BoardCommand::Unclaim(UnclaimArgs {
            id: id(),
            takeover: m.get_flag("takeover"),
            reason: text(m, "reason"),
            task: text(m, "task"),
        }),
        "unblock" => BoardCommand::Unblock(UnblockArgs { id: id(), task: text(m, "task") }),
        "lint" => BoardCommand::Lint(LintArgs { blocking: m.get_flag("blocking") }),
        "refresh" => BoardCommand::Refresh,
        "init" => BoardCommand::Init(init_args(m)),
        other => parse_r210(other, m)
            .or_else(|| parse_r404(other, m))
            .or_else(|| (other == "verified-at-repin").then(|| BoardCommand::VerifiedAtRepin(repin_args(m))))
            .unwrap_or_else(|| unreachable!("정의하지 않은 하위 명령: {other}")),
    };
    Ok(Invocation { home, command: PmCommand::Board(command) })
}

/// `verified-at-repin` 의 해석 값.
fn repin_args(m: &ArgMatches) -> RepinArgs {
    RepinArgs {
        repo: required(m, "repo"),
        sha: text(m, "sha"),
        pages: m.get_many::<String>("pages").map(|pages| pages.cloned().collect()),
        dry_run: m.get_flag("dry_run"),
    }
}

pub(crate) fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

fn ids(matches: &ArgMatches) -> Vec<String> {
    matches.get_many::<String>("ids").expect("clap 이 확인한 필수 인자").cloned().collect()
}

fn edit_args(m: &ArgMatches) -> Result<EditArgs, clap::Error> {
    let list = |id: &str| m.get_one::<ListEdit>(id).cloned();
    let ids = ids(m);
    let edit = TicketEdit {
        title: text(m, "title"),
        move_to: text(m, "move_to"),
        depends: list("depends"),
        touches: list("touches"),
        tags: list("tag"),
        tier: text(m, "tier"),
        design: text(m, "design"),
        estimate: text(m, "estimate"),
        cluster: text(m, "cluster").map(|cluster| (cluster != NOTHING).then_some(cluster)),
    };
    if edit == TicketEdit::default() {
        let text = format!("고칠 것을 적지 않았다. 예: `pm board edit {} --tag +<태그>`. 고칠 수 있는 것은 `pm board edit --help` 에 있다\n", ids.join(" "));
        return Err(clap::Error::raw(ErrorKind::MissingRequiredArgument, text));
    }
    if edit.title.is_some() && ids.len() > 1 {
        return Err(clap::Error::raw(ErrorKind::ArgumentConflict, format!("`--title` 은 티켓 하나에만 준다. 적은 티켓: {}\n", ids.join(", "))));
    }
    Ok(EditArgs { ids, edit, dry_run: m.get_flag("dry_run"), json: m.get_flag("json") })
}

/// clap 이 필수로 확인한 인자.
pub(crate) fn required(matches: &ArgMatches, id: &str) -> String {
    text(matches, id).expect("clap 이 확인한 필수 인자")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<OsString> {
        std::iter::once("pm").chain(args.iter().copied()).map(OsString::from).collect()
    }

    fn board(args: &[&str]) -> BoardCommand {
        let mut full = vec!["board"];
        full.extend(args);
        match parse(argv(&full)).unwrap_or_else(|e| panic!("{args:?}: {e}")).command {
            PmCommand::Board(command) => command,
            _ => panic!("board 가 아니다"),
        }
    }

    fn list(args: &[&str]) -> ListArgs {
        let mut full = vec!["list"];
        full.extend(args);
        match board(&full) {
            BoardCommand::List(list) => list,
            _ => panic!("list 가 아니다"),
        }
    }

    fn claim(args: &[&str]) -> ClaimArgs {
        let mut full = vec!["claim", "T-0001"];
        full.extend(args);
        match board(&full) {
            BoardCommand::Claim(claim) => claim,
            _ => panic!("claim 이 아니다"),
        }
    }

    fn error_code(args: &[&str]) -> i32 {
        parse(argv(args)).err().expect("해석 오류여야 한다").exit_code()
    }

    fn subcommand(name: &str) -> Command {
        command().find_subcommand("board").unwrap().find_subcommand(name).unwrap().clone()
    }

    fn longs(name: &str) -> Vec<String> {
        let mut longs: Vec<String> =
            subcommand(name).get_arguments().filter_map(|arg| arg.get_long().map(str::to_string)).collect();
        longs.sort_unstable();
        longs
    }

    fn positionals(name: &str) -> Vec<String> {
        subcommand(name).get_positionals().map(|arg| arg.get_value_names().map_or(arg.get_id().to_string(), |v| v[0].to_string())).collect()
    }

    #[test]
    fn options_match_the_python_parser() {
        let status = subcommand("list").get_arguments().find(|arg| arg.get_id() == "status").unwrap().clone();
        let values: Vec<String> = status.get_possible_values().iter().map(|v| v.get_name().to_string()).collect();
        assert_eq!(values, ["draft", "open", "claimed", "blocked", "done", "discarded", "all"]);
        let table: [(&str, &[&str], &[&str]); 25] = [
            ("list", &["all", "json", "mine", "status", "tag", "task"], &[]),
            ("show", &["json", "links"], &["T-NNNN"]),
            ("edit", &["cluster", "depends", "design", "dry-run", "estimate", "json", "move-to", "tag", "tier", "title", "touches"], &["T-NNNN"]),
            ("claim", &["repo", "slot", "task", "user"], &["T-NNNN"]),
            ("complete", &["allow-missing-log", "allow-untested", "task", "tests-pass"], &["T-NNNN"]),
            ("discard", &["dry-run", "into", "json", "reason"], &["T-NNNN"]),
            ("reopen", &["dry-run", "json", "reason"], &["T-NNNN"]),
            ("block", &["reason", "task"], &["T-NNNN"]),
            ("unclaim", &["reason", "takeover", "task"], &["T-NNNN"]),
            ("unblock", &["task"], &["T-NNNN"]),
            ("new", &["depends", "design", "estimate", "prefix", "repo", "slot", "tag", "task", "tier", "touches", "user", "user-ack"], &["title"]),
            ("promote", &[], &["T-NNNN"]),
            ("promote-scope", &["to"], &["file"]),
            ("idea", &[], &[]),
            ("reid", &["dry-run", "json", "user-ack"], &["지금 번호=새 번호"]),
            ("prefix", &[], &[]),
            ("lint", &["blocking"], &[]),
            ("refresh", &[], &[]),
            ("init", &["area", "owner", "prefix", "repo", "task", "user", "user-ack"], &[]),
            ("cluster", &[], &[]),
            ("review", &[], &[]),
            ("section-add", &["label", "role"], &["T-NNNN"]),
            ("regression", &["after-failure", "cwd", "repo", "slot", "task"], &["action"]),
            ("live-test", &["cwd", "repo", "rev", "slot", "task"], &["action"]),
            ("verified-at-repin", &["dry-run", "page", "repo", "sha"], &[]),
        ];
        for (name, options, positional) in table {
            assert_eq!(longs(name), options, "{name}");
            assert_eq!(positionals(name), positional, "{name}");
        }
        let mut names: Vec<String> =
            command().find_subcommand("board").unwrap().get_subcommands().map(|c| c.get_name().to_string()).collect();
        names.sort_unstable();
        let mut expected: Vec<&str> = table.iter().map(|(name, _, _)| *name).collect();
        expected.sort_unstable();
        assert_eq!(names, expected);
        // 위치 인자 표기 `T-NNNN` 은 티켓을 받는 모든 하위 명령이 같다(`test_board_list_scope` 의 표기 시험을 넓힘).
        let without_ticket =
            ["list", "new", "promote-scope", "idea", "reid", "prefix", "lint", "refresh", "init", "cluster", "review", "regression", "live-test", "verified-at-repin"];
        for (name, _, positional) in table.iter().filter(|(name, _, _)| !without_ticket.contains(name)) {
            assert_eq!(positional[0], "T-NNNN", "{name}");
        }
    }

    #[test]
    fn values_like_argparse() {
        let parsed = list(&["--sta", "done", "--status", "open", "--mine", "--mine", "--tag", "-1", "--task=t1"]);
        assert_eq!(parsed.status.as_deref(), Some("open"));
        assert!(parsed.mine && !parsed.all);
        assert_eq!((parsed.tag.as_deref(), parsed.task.as_deref()), (Some("-1"), Some("t1")));
        assert_eq!(list(&["--tag="]).tag.as_deref(), Some(""));
        match board(&["show", "--", "T-0001"]) {
            BoardCommand::Show(show) => assert_eq!(show.id, "T-0001"),
            _ => panic!("show 가 아니다"),
        }
        let invocation = parse(argv(&["--home", "x", "board", "list"])).unwrap();
        assert_eq!(invocation.home, Some(PathBuf::from("x")));
    }

    /// 설계 "인자 해석" 절의 Python 실측 값 — 앞부분 일치, 반복은 마지막 값, 빈 값.
    #[test]
    fn r209_values_match_python_measurements() {
        let parsed = claim(&["--t", "t1", "--u", "me", "--re", "code", "--s", "2"]);
        assert_eq!(
            (parsed.task.as_deref(), parsed.user.as_deref(), parsed.repo.as_deref(), parsed.slot),
            (Some("t1"), Some("me"), Some("code"), Some(2))
        );
        assert_eq!(claim(&["--task", "a", "--task", "b"]).task.as_deref(), Some("b"));
        match board(&["complete", "T-0001", "--te", "--allow-m"]) {
            BoardCommand::Complete(c) => {
                assert!(c.tests_pass && c.allow_missing_log && !c.allow_untested);
            }
            _ => panic!(),
        }
        match board(&["discard", "T-0001", "T-0002", "--r", "x", "--reason", "y", "--in", "T-0020, T-0021"]) {
            BoardCommand::Discard(d) => {
                assert_eq!((d.ids.join(" ").as_str(), d.reason.as_str(), d.into.join(" ").as_str()), ("T-0001 T-0002", "y", "T-0020 T-0021"))
            }
            _ => panic!(),
        }
        match board(&["discard", "T-0001", "--reason=-막힘 사유"]) {
            BoardCommand::Discard(d) => assert_eq!(d.reason, "-막힘 사유"),
            _ => panic!(),
        }
        match board(&["unclaim", "T-0001", "--tak", "--reason="]) {
            BoardCommand::Unclaim(u) => assert!(u.takeover && u.reason.as_deref() == Some("") && u.task.is_none()),
            _ => panic!(),
        }
        match board(&["block", "T-0001", "--reason", "  공백  "]) {
            BoardCommand::Block(b) => assert_eq!(b.reason, "  공백  "),
            _ => panic!(),
        }
    }

    /// 고치는 명령의 값. 뺄 값은 `-` 로 시작해도 받고, 다음 옵션은 값으로 삼키지 않는다.
    #[test]
    fn edit_reads_its_lists_and_refuses_bad_shapes() {
        let BoardCommand::Edit(edit) = board(&["edit", "T-0001", "T-0002", "--depends", "-T-0009", "--tag", "+ui,-api", "--touches", "none", "--cluster", "none", "--dry-run"]) else { panic!() };
        let change = |add: &[&str], drop: &[&str]| ListEdit::Change { add: add.iter().map(|word| word.to_string()).collect(), drop: drop.iter().map(|word| word.to_string()).collect() };
        assert_eq!((edit.ids.len(), edit.edit.depends.clone(), edit.edit.tags.clone()), (2, Some(change(&[], &["T-0009"])), Some(change(&["ui"], &["api"]))));
        assert_eq!((edit.edit.touches.clone(), edit.edit.cluster.clone(), edit.dry_run), (Some(ListEdit::Set(vec![])), Some(None), true));
        for args in [
            &["T-0001"][..],
            &["T-0001", "--dry-run"],
            &["--tier", "hard"],
            &["T-0001", "--tier", "huge"],
            &["T-0001", "T-0002", "--title", "x"],
            &["T-0001", "--title", "  "],
            &["T-0001", "--title", "a\nb"],
            &["T-0001", "--depends", "--tag", "x"],
            &["T-0001", "--depends", "+T-0002,T-0003"],
            &["T-0001", "--tier", "hard", "--task", "main"],
            &["T1", "--tier", "hard"],
        ] {
            assert_eq!(error_code(&[&["board", "edit"], args].concat()), 2, "{args:?}");
        }
    }

    /// `test_add_identity_args_defaults_none_when_omitted`.
    #[test]
    fn add_identity_args_defaults_none_when_omitted() {
        let parsed = claim(&[]);
        assert_eq!((parsed.repo, parsed.slot, parsed.task), (None, None, None));
    }

    /// `test_add_identity_args_registers_task`.
    #[test]
    fn add_identity_args_registers_task() {
        let parsed = claim(&["--task", "payments-refactor"]);
        assert_eq!((parsed.task.as_deref(), parsed.repo, parsed.slot), (Some("payments-refactor"), None, None));
        let both = claim(&["--task", "job1", "--repo", "A", "--slot", "2"]);
        assert_eq!((both.task.as_deref(), both.repo.as_deref(), both.slot), (Some("job1"), Some("A"), Some(2)));
    }

    /// Python `test_task_workspace_wiring.py::test_ticket_finish_rejects_task_workspace_pin_mix_before_finisher`,
    /// `test_t0929_consumers_finish_keeps_mix_refusal`, `test_t0929_consumers_bootstrap_handoff_keep_mix_refusal` — 종결·부트스트랩·핸드오프에
    /// `--task` 와 `--repo`·`--slot` 을 섞으면 인자 해석에서 사용 오류 2 로 끝난다(명령 몸통에 닿지 않는다). Rust 판의 이 셋은 작업 트리
    /// 지정 인자가 없다.
    #[test]
    fn finish_bootstrap_handoff_refuse_task_with_workspace_pin() {
        for extra in [&["--repo", "A"][..], &["--repo", "A", "--slot", "1"], &["--slot", "1"]] {
            let finish: Vec<&str> = ["finish", "T-0001", "--task", "job10"].iter().copied().chain(extra.iter().copied()).collect();
            assert_eq!(error_code(&finish), 2, "{finish:?}");
            let cluster: Vec<&str> = ["finish", "--cluster", "C-cluster", "--task", "main"].iter().copied().chain(extra.iter().copied()).collect();
            assert_eq!(error_code(&cluster), 2, "{cluster:?}");
            for name in ["bootstrap", "handoff"] {
                let mixed: Vec<&str> = [name, "--task", "main"].iter().copied().chain(extra.iter().copied()).collect();
                assert_eq!(error_code(&mixed), 2, "{mixed:?}");
            }
        }
    }

    /// `--slot` 은 Python `int()` 처럼 읽는다(앞뒤 공백, `+` 부호, `_` 구분, 음수). `str::parse` 로는 셋이 실패한다.
    #[test]
    fn slot_is_read_like_python_int() {
        for (text, want) in [(" 7 ", 7), ("+5", 5), ("1_0", 10), ("-1", -1), ("0", 0), ("12", 12)] {
            assert_eq!(claim(&["--slot", text]).slot, Some(want), "{text:?}");
        }
        for text in ["x", "0x1", "1.0", "", "1__0", "_1", "-1e3", "７", "١", "99999999999999999999"] {
            assert_eq!(error_code(&["board", "claim", "T-0001", "--slot", text]), 2, "{text:?}");
        }
    }

    #[test]
    fn parse_errors_are_2_and_help_is_0() {
        for args in [
            &["board", "list", "--bogus"][..],
            &["board", "list", "--status", "nope"],
            &["board", "list", "--status"],
            &["board", "list", "--t", "x"],
            &["board", "list", "--all=1"],
            &["board", "show"],
            &["board", "show", "T-0001", "T-0002"],
            &["board", "bogus"],
            &["board", "help"],
            &["board"],
            &["board", "list", "--home", "x"],
            &["board", "claim"],
            &["board", "claim", "T-0001", "T-0002"],
            &["board", "claim", "T-0001", "--home", "x"],
            &["board", "complete", "T-0001", "--allow"],
            &["board", "complete", "T-0001", "--t", "x"],
            &["board", "complete", "T-0001", "--tests-pass=1"],
            &["board", "complete", "T-0001", "--cluster-close", "C-x"],
            &["board", "discard", "T-0001", "bogus", "--reason", "x"],
            &["board", "discard", "T-0001"],
            &["board", "discard", "T-0001", "--reason", " "],
            &["board", "discard", "T-0001", "merged", "--reason", "x"],
            &["board", "discard", "T-0001", "--into", "x", "--reason", "x"],
            &["board", "discard", "T-0001", "--reason", "-막힘 사유"],
            &["board", "reopen", "T-0001"],
            &["board", "reopen", "T-0001", "--task", "t1", "--reason", "x"],
            &["board", "reopen", "T-0001", "--t", "t1", "--reason", "x"],
            &["board", "block", "T-0001"],
            &["board", "unclaim", "T-0001", "--ta", "t1"],
            &["board", "unclaim", "T-0001", "--takeover=yes"],
            &["board", "unblock", "T-0001", "--reason", "x"],
            &["board", "cla", "T-0001"],
        ] {
            assert_eq!(error_code(args), 2, "{args:?}");
        }
        for args in [&["board", "list", "-h"][..], &["board", "list", "--h"], &["board", "claim", "--h"], &["board", "complete", "-h"]] {
            assert_eq!(error_code(args), 0, "{args:?}");
        }
    }

    /// `lint`·`refresh` 의 인자 사례(설계 3장). 해석 오류 16개는 Python 처럼 종료 2 이고, `lint --`·`refresh --` 는 clap 이 끝
    /// 표시로 받아 해석이 성공한다(Python 은 종료 2, T-1096 PM 판단 4 의 `list --` 와 같은 예외).
    #[test]
    fn lint_and_refresh_arguments() {
        for args in [
            &["board", "lint", "--blocking=1"][..],
            &["board", "lint", "--blocking="],
            &["board", "lint", "x"],
            &["board", "lint", "-b"],
            &["board", "lint", "--no-blocking"],
            &["board", "lint", "--blockingx"],
            &["board", "lint", "-x"],
            &["board", "lint", "--blocking", "x"],
            &["board", "refresh", "x"],
            &["board", "refresh", "--blocking"],
            &["board", "refresh", "-x"],
            &["board", "refresh", "--b"],
            &["board", "lin"],
            &["board", "refres"],
            &["board", "LINT"],
            &["board", "lint", "--", "x"],
        ] {
            assert_eq!(error_code(args), 2, "{args:?}");
        }
        assert!(matches!(board(&["lint", "--"]), BoardCommand::Lint(LintArgs { blocking: false })));
        assert!(matches!(board(&["lint", "--b", "--blocking"]), BoardCommand::Lint(LintArgs { blocking: true })));
        assert!(matches!(board(&["refresh", "--"]), BoardCommand::Refresh));
    }

    /// `test_board_list_scope.py::test_idea_id_arg_keeps_plain_metavar` — idea 를 받는 `idea promote`·`idea kill` 의 사용법 줄에는 티켓
    /// 표기 `T-NNNN` 이 붙지 않는다.
    #[test]
    fn idea_id_arg_keeps_plain_metavar() {
        let board = command().find_subcommand("board").unwrap().clone();
        let idea = board.find_subcommand("idea").unwrap().clone();
        for verb in ["promote", "kill"] {
            let usage = idea.find_subcommand(verb).unwrap().clone().render_usage().to_string();
            assert!(!usage.contains("T-NNNN"), "idea {verb}: {usage}");
        }
    }

    #[test]
    fn complete_help_names_its_choices() {
        let error = parse(argv(&["board", "complete", "T-0001", "--help"])).err().unwrap();
        let help = error.render().to_string();
        assert!(help.contains("\n\nUsage: pm board complete [OPTIONS] <T-NNNN>"), "{help}");
        assert!(help.contains("--tests-pass"), "{help}");
    }
    // ── R2-10 하위 명령(설계 "인자 해석" 절, 실측 6 의 Python 값) ──

    const R210_OK: [(&[&str], &str); 51] = [
        (&["new", "제목", "--task", "t1"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=null;task=\"t1\";tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--to", "a.py"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=\"a.py\";user=null;user_ack=null"),
        (&["new", "제목", "--des", "done"], "cmd=\"new\";depends=null;design=\"done\";estimate=\"small\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--dep", "T-1"], "cmd=\"new\";depends=\"T-1\";design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--p", "abc"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=\"abc\";repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--user-a", "abc"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=\"abc\""),
        (&["new", "제목", "--user", "me", "--user-ack", "abc"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=\"me\";user_ack=\"abc\""),
        (&["new", "제목", "--e", "large"], "cmd=\"new\";depends=null;design=null;estimate=\"large\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--estimate=medium"], "cmd=\"new\";depends=null;design=null;estimate=\"medium\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--slot", " 2 "], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=2;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--slot", "-1"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=-1;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--r", "code"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=\"code\";slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "-1"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"-1\";touches=null;user=null;user_ack=null"),
        (&["new", "--", "-x"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"-x\";touches=null;user=null;user_ack=null"),
        (&["new", ""], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--tag", "-1"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=\"-1\";task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--prefix="], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=\"\";repo=null;slot=null;tag=null;task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["new", "제목", "--tag", "a", "--tag", "b"], "cmd=\"new\";depends=null;design=null;estimate=\"small\";prefix=null;repo=null;slot=null;tag=\"b\";task=null;tier=\"normal\";title=\"제목\";touches=null;user=null;user_ack=null"),
        (&["promote", "T-0001"], "cmd=\"promote\";id=\"T-0001\""),
        (&["promote", "-1"], "cmd=\"promote\";id=\"-1\""),
        (&["promote", "--", "T-0001"], "cmd=\"promote\";id=\"T-0001\""),
        (&["promote-scope", "a.md", "--to", "fam"], "cmd=\"promote-scope\";file=\"a.md\";to=\"fam\""),
        (&["promote-scope", "a.md", "--t", "fam"], "cmd=\"promote-scope\";file=\"a.md\";to=\"fam\""),
        (&["promote-scope", "a.md", "--to="], "cmd=\"promote-scope\";file=\"a.md\";to=\"\""),
        (&["promote-scope", "a.md", "--to", "a", "--to", "b"], "cmd=\"promote-scope\";file=\"a.md\";to=\"b\""),
        (&["idea", "list"], "cmd=\"idea\";idea_cmd=\"list\";status=null;tag=null"),
        (&["idea", "list", "--s", "open"], "cmd=\"idea\";idea_cmd=\"list\";status=\"open\";tag=null"),
        (&["idea", "list", "--status", "promoted"], "cmd=\"idea\";idea_cmd=\"list\";status=\"promoted\";tag=null"),
        (&["idea", "list", "--t", "x"], "cmd=\"idea\";idea_cmd=\"list\";status=null;tag=\"x\""),
        (&["idea", "new", "제목", "글"], "cmd=\"idea\";idea_cmd=\"new\";tag=null;text=\"글\";title=\"제목\""),
        (&["idea", "new", "제목", "--tag", "x,y"], "cmd=\"idea\";idea_cmd=\"new\";tag=\"x,y\";text=null;title=\"제목\""),
        (&["idea", "promote", "0001"], "cmd=\"idea\";id=\"0001\";idea_cmd=\"promote\""),
        (&["idea", "kill", "-1"], "cmd=\"idea\";id=\"-1\";idea_cmd=\"kill\""),
        (&["reid", "T-0001=T-0100"], "cmd=\"reid\";dry_run=false;json=false;pairs=[\"T-0001=T-0100\"];user_ack=null"),
        (&["reid", "T-0001=T-0100", "T-0002=T-0101", "--u", "abc"], "cmd=\"reid\";dry_run=false;json=false;pairs=[\"T-0001=T-0100\",\"T-0002=T-0101\"];user_ack=\"abc\""),
        (&["reid", "T-0001", "T-0100", "--d", "--j"], "cmd=\"reid\";dry_run=true;json=true;pairs=[\"T-0001\",\"T-0100\"];user_ack=null"),
        (&["prefix", "list"], "cmd=\"prefix\";prefix_cmd=\"list\""),
        (&["prefix", "rename", "abc", "xyz"], "cmd=\"prefix\";dry_run=false;dst=\"xyz\";json=false;prefix_cmd=\"rename\";src=\"abc\";user_ack=null"),
        (&["prefix", "rename", "abc", "xyz", "--d"], "cmd=\"prefix\";dry_run=true;dst=\"xyz\";json=false;prefix_cmd=\"rename\";src=\"abc\";user_ack=null"),
        (&["prefix", "rename", "abc", "xyz", "--u", "xyz"], "cmd=\"prefix\";dry_run=false;dst=\"xyz\";json=false;prefix_cmd=\"rename\";src=\"abc\";user_ack=\"xyz\""),
        (&["prefix", "strip", "abc"], "cmd=\"prefix\";dry_run=false;json=false;prefix=\"abc\";prefix_cmd=\"strip\""),
        (&["prefix", "merge", "a", "--into", "b"], "cmd=\"prefix\";dry_run=false;into=\"b\";json=false;prefix_cmd=\"merge\";reorder_chronological=false;sources=[\"a\"];user_ack=null"),
        (&["prefix", "merge", "a", "b", "c", "--into", "d"], "cmd=\"prefix\";dry_run=false;into=\"d\";json=false;prefix_cmd=\"merge\";reorder_chronological=false;sources=[\"a\",\"b\",\"c\"];user_ack=null"),
        (&["prefix", "merge", "a", "--i", "b"], "cmd=\"prefix\";dry_run=false;into=\"b\";json=false;prefix_cmd=\"merge\";reorder_chronological=false;sources=[\"a\"];user_ack=null"),
        (&["prefix", "merge", "a", "--into", "b", "--r"], "cmd=\"prefix\";dry_run=false;into=\"b\";json=false;prefix_cmd=\"merge\";reorder_chronological=true;sources=[\"a\"];user_ack=null"),
        (&["prefix", "merge", "a", "--into", "b", "--re"], "cmd=\"prefix\";dry_run=false;into=\"b\";json=false;prefix_cmd=\"merge\";reorder_chronological=true;sources=[\"a\"];user_ack=null"),
        (&["prefix", "merge", "a", "--into", "b", "--into", "c"], "cmd=\"prefix\";dry_run=false;into=\"c\";json=false;prefix_cmd=\"merge\";reorder_chronological=false;sources=[\"a\"];user_ack=null"),
        (&["prefix", "merge", "-1", "--into", "b"], "cmd=\"prefix\";dry_run=false;into=\"b\";json=false;prefix_cmd=\"merge\";reorder_chronological=false;sources=[\"-1\"];user_ack=null"),
        (&["prefix", "delete", "abc"], "cmd=\"prefix\";dry_run=false;json=false;prefix=\"abc\";prefix_cmd=\"delete\""),
        (&["prefix", "delete", "abc", "--dry-run"], "cmd=\"prefix\";dry_run=true;json=false;prefix=\"abc\";prefix_cmd=\"delete\""),
        (&["prefix", "rename", "abc", "xyz", "--dry-run", "--dry-run"], "cmd=\"prefix\";dry_run=true;dst=\"xyz\";json=false;prefix_cmd=\"rename\";src=\"abc\";user_ack=null"),
    ];
    const R210_ERRORS: [&[&str]; 51] = [
        &["new", "제목", "--t", "t1"],
        &["new", "제목", "--ta", "t1"],
        &["new", "제목", "--de", "T-0001"],
        &["new", "제목", "--d", "x"],
        &["new", "제목", "--u", "me"],
        &["new", "제목", "--us", "me"],
        &["new", "제목", "--estimate", "huge"],
        &["new", "제목", "--estimate", "Large"],
        &["new", "제목", "--slot", "x"],
        &["new"],
        &["new", "a", "b"],
        &["new", "-x"],
        &["new", "제목", "--tag", "-a,b"],
        &["new", "제목", "--design", "-x"],
        &["new", "제목", "--task"],
        &["promote"],
        &["promote", "T-0001", "T-0002"],
        &["promote", "T-0001", "--task", "t1"],
        &["promote-scope", "a.md"],
        &["promote-scope", "--to", "fam"],
        &["promote-scope", "a.md", "--to", "-x"],
        &["promote-scope", "-a.md", "--to", "x"],
        &["promote-sc", "a.md", "--to", "x"],
        &["idea"],
        &["idea", "list", "--status", "done"],
        &["idea", "list", "--status", "Open"],
        &["idea", "list", "extra"],
        &["idea", "new"],
        &["idea", "new", "-x"],
        &["idea", "promote"],
        &["idea", "kill", "0001", "0002"],
        &["idea", "show", "0001"],
        &["idea", "pro", "0001"],
        &["idea", "new", "제목", "--task", "t1"],
        &["reid"],
        &["reid", "T-0001=T-0100", "--dry-run=1"],
        &["reid", "T-0001=T-0100", "--repo", "code"],
        &["reid", "T-0001=T-0100", "--task", "main"],
        &["reid", "T-0001=T-0100", "--json"],
        &["prefix", "delete", "abc", "--json"],
        &["prefix"],
        &["prefix", "list", "x"],
        &["prefix", "rename", "abc"],
        &["prefix", "rename", "abc", "-x"],
        &["prefix", "strip", "abc", "--user-ack", "x"],
        &["prefix", "strip"],
        &["prefix", "merge", "--into", "b"],
        &["prefix", "merge", "a"],
        &["prefix", "merge", "a", "--into", "-x"],
        &["prefix", "delete"],
        &["prefix", "del", "abc"],
    ];

    fn json(value: Option<&str>) -> String {
        value.map_or("null".to_string(), pm_pycompat::pyjson::dumps_str)
    }

    fn flag_text(value: bool) -> String {
        value.to_string()
    }

    /// 해석 값을 Python 실측과 같은 `키=값` 꼴로(키 이름 순).
    fn r210_values(command: &BoardCommand) -> String {
        let mut pairs: Vec<(&str, String)> = match command {
            BoardCommand::New(a) => vec![
                ("cmd", json(Some("new"))),
                ("title", json(Some(&a.title))),
                ("touches", json(a.touches.as_deref())),
                ("depends", json(a.depends.as_deref())),
                ("tag", json(a.tag.as_deref())),
                ("estimate", json(Some(&a.estimate))),
                ("tier", json(Some(&a.tier))),
                ("design", json(a.design.as_deref())),
                ("prefix", json(a.prefix.as_deref())),
                ("user_ack", json(a.user_ack.as_deref())),
                ("user", json(a.user.as_deref())),
                ("repo", json(a.repo.as_deref())),
                ("slot", a.slot.map_or("null".to_string(), |n| n.to_string())),
                ("task", json(a.task.as_deref())),
            ],
            BoardCommand::Promote(a) => vec![("cmd", json(Some("promote"))), ("id", json(Some(&a.id)))],
            BoardCommand::PromoteScope(a) => vec![("cmd", json(Some("promote-scope"))), ("file", json(Some(&a.file))), ("to", json(Some(&a.to)))],
            BoardCommand::Idea(idea) => {
                let mut pairs = vec![("cmd", json(Some("idea")))];
                match idea {
                    IdeaCommand::List { status, tag } => pairs.extend([
                        ("idea_cmd", json(Some("list"))),
                        ("status", json(status.as_deref())),
                        ("tag", json(tag.as_deref())),
                    ]),
                    IdeaCommand::New { title, text, tag } => {
                        pairs.extend([("idea_cmd", json(Some("new"))), ("title", json(Some(title))), ("text", json(text.as_deref())), ("tag", json(tag.as_deref()))])
                    }
                    IdeaCommand::Promote { id } => pairs.extend([("idea_cmd", json(Some("promote"))), ("id", json(Some(id)))]),
                    IdeaCommand::Kill { id } => pairs.extend([("idea_cmd", json(Some("kill"))), ("id", json(Some(id)))]),
                }
                pairs
            }
            BoardCommand::Reid(a) => vec![
                ("cmd", json(Some("reid"))),
                ("pairs", format!("[{}]", a.pairs.iter().map(|pair| json(Some(pair))).collect::<Vec<_>>().join(","))),
                ("user_ack", json(a.user_ack.as_deref())),
                ("dry_run", flag_text(a.dry_run)),
                ("json", flag_text(a.json)),
            ],
            BoardCommand::Prefix(prefix) => {
                let mut pairs = vec![("cmd", json(Some("prefix")))];
                match prefix {
                    PrefixCommand::List => pairs.push(("prefix_cmd", json(Some("list")))),
                    PrefixCommand::Rename { src, dst, user_ack, dry_run, json: as_json } => pairs.extend([
                        ("prefix_cmd", json(Some("rename"))),
                        ("src", json(Some(src))),
                        ("dst", json(Some(dst))),
                        ("user_ack", json(user_ack.as_deref())),
                        ("dry_run", flag_text(*dry_run)),
                        ("json", flag_text(*as_json)),
                    ]),
                    PrefixCommand::Strip { prefix, dry_run, json: as_json } => pairs.extend([
                        ("prefix_cmd", json(Some("strip"))),
                        ("prefix", json(Some(prefix))),
                        ("dry_run", flag_text(*dry_run)),
                        ("json", flag_text(*as_json)),
                    ]),
                    PrefixCommand::Merge { sources, into, user_ack, reorder_chronological, dry_run, json: as_json } => pairs.extend([
                        ("prefix_cmd", json(Some("merge"))),
                        ("sources", format!("[{}]", sources.iter().map(|s| json(Some(s))).collect::<Vec<_>>().join(","))),
                        ("into", json(Some(into))),
                        ("user_ack", json(user_ack.as_deref())),
                        ("reorder_chronological", flag_text(*reorder_chronological)),
                        ("dry_run", flag_text(*dry_run)),
                        ("json", flag_text(*as_json)),
                    ]),
                    PrefixCommand::Delete { prefix, dry_run, json: as_json } => pairs.extend([
                        ("prefix_cmd", json(Some("delete"))),
                        ("prefix", json(Some(prefix))),
                        ("dry_run", flag_text(*dry_run)),
                        ("json", flag_text(*as_json)),
                    ]),
                }
                pairs
            }
            _ => panic!("R2-10 하위 명령이 아니다"),
        };
        pairs.sort_by(|a, b| a.0.cmp(b.0));
        pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(";")
    }

    /// 해석이 성공하는 사례 51개 — 값이 argparse 와 같다(앞부분 일치, 반복은 마지막 값, 빈 값, `-` 로 시작하는 수).
    #[test]
    fn r210_values_match_python_measurements() {
        for (args, want) in R210_OK {
            assert_eq!(r210_values(&board(args)), want, "{args:?}");
        }
    }

    /// 두 판 모두 해석 오류(종료 코드 2)인 실측 사례 51개와 묶음 단독·도움말(종료 코드 0).
    #[test]
    fn r210_parse_errors_are_2_and_help_is_0() {
        for args in R210_ERRORS {
            let mut full = vec!["board"];
            full.extend(args.iter().copied());
            assert_eq!(error_code(&full), 2, "{args:?}");
        }
        for args in [&["board", "new", "제목", "--h"][..], &["board", "idea", "--help"], &["board", "prefix", "merge", "-h"]] {
            assert_eq!(error_code(args), 0, "{args:?}");
        }
    }

    /// 다른 동작 1·2·3 — 전각 숫자 `--slot`, `-` 로 시작하고 공백을 품은 제목은 해석 오류, merge 의 옵션 뒤 위치 인자는 원본에 더한다.
    #[test]
    fn r210_differences_from_argparse() {
        assert_eq!(error_code(&["board", "new", "제목", "--slot", "７"]), 2);
        assert_eq!(error_code(&["board", "new", "-x y"]), 2);
        match board(&["prefix", "merge", "a", "--into", "b", "c"]) {
            BoardCommand::Prefix(PrefixCommand::Merge { sources, into, .. }) => assert_eq!((sources, into.as_str()), (vec!["a".to_string(), "c".to_string()], "b")),
            _ => panic!("merge 가 아니다"),
        }
    }

    /// `idea`·`prefix` 안쪽 하위 명령의 인자(이름·값 이름)가 Python 파서와 같다.
    #[test]
    fn r210_group_options_match_the_python_parser() {
        let leaf = |group: &str, name: &str| -> Command {
            command().find_subcommand("board").unwrap().find_subcommand(group).unwrap().find_subcommand(name).unwrap().clone()
        };
        let table: [(&str, &str, &[&str], &[&str]); 9] = [
            ("idea", "list", &["status", "tag"], &[]),
            ("idea", "new", &["tag"], &["title", "글"]),
            ("idea", "promote", &[], &["id"]),
            ("idea", "kill", &[], &["id"]),
            ("prefix", "list", &[], &[]),
            ("prefix", "rename", &["dry-run", "json", "user-ack"], &["src", "dst"]),
            ("prefix", "strip", &["dry-run", "json"], &["prefix"]),
            ("prefix", "merge", &["dry-run", "into", "json", "reorder-chronological", "user-ack"], &["sources"]),
            ("prefix", "delete", &["dry-run", "json"], &["prefix"]),
        ];
        for (group, name, options, positional) in table {
            let sub = leaf(group, name);
            let mut longs: Vec<String> = sub.get_arguments().filter_map(|arg| arg.get_long().map(str::to_string)).collect();
            longs.sort_unstable();
            assert_eq!(longs, options, "{group} {name}");
            let names: Vec<String> = sub.get_positionals().map(|arg| arg.get_value_names().map_or(arg.get_id().to_string(), |v| v[0].to_string())).collect();
            assert_eq!(names, positional, "{group} {name}");
        }
        let status = leaf("idea", "list").get_arguments().find(|arg| arg.get_id() == "status").unwrap().clone();
        let values: Vec<String> = status.get_possible_values().iter().map(|v| v.get_name().to_string()).collect();
        assert_eq!(values, IDEA_STATUS_DIRS);
        let estimate = subcommand("new").get_arguments().find(|arg| arg.get_id() == "estimate").unwrap().clone();
        let values: Vec<String> = estimate.get_possible_values().iter().map(|v| v.get_name().to_string()).collect();
        assert_eq!(values, ESTIMATE_VALUES);
    }

    /// 최상위 앞 갈래: `config`·`worktree` 는 각자의 해석으로, `board` 는 그대로. 하위 명령이 빠진 `pm config` 는 도움말과 1.
    #[test]
    fn top_level_branches_route_config_and_worktree() {
        let parsed = parse(argv(&["--home", "h", "config", "repo", "list"])).unwrap();
        assert_eq!(parsed.home, Some(PathBuf::from("h")));
        assert!(matches!(parsed.command, PmCommand::Config(ConfigCommand::RepoList)));
        assert!(matches!(parse(argv(&["worktree", "record", "R_1"])).unwrap().command, PmCommand::Worktree(WorktreeCommand::Record { .. })));
        assert!(matches!(parse(argv(&["config"])).unwrap().command, PmCommand::ConfigBare { .. }));
        assert!(matches!(board(&["list"]), BoardCommand::List(_)));
        assert_eq!(error_code(&["worktree"]), 2);
        assert!(matches!(parse(argv(&["config", "status"])).unwrap().command, PmCommand::Config(ConfigCommand::Status { json: false, with_remote: false, with_board: false, with_adapters: false })));
        assert!(matches!(parse(argv(&["local-conf", "--keys"])).unwrap().command, PmCommand::LocalConf { json: false }));
        assert_eq!(error_code(&["config", "harness"]), 2, "뒤 티켓 하위 명령은 아직 없다(R3-05 설계 D10)");
    }

    // ── R4-04 하위 명령(설계 8장 인자 표) ─────────────────────────────

    #[test]
    fn r404_cluster_new_and_show_values() {
        let BoardCommand::Cluster(ClusterCommand::New(args)) =
            board(&["cluster", "new", "gen", "--tickets", "T-0001,T-0002", "--spike", "x.md", "--task", "t1", "--repo", "code", "--slot", "2"])
        else {
            panic!("cluster new 가 아니다")
        };
        assert_eq!((args.name.as_str(), args.tickets.as_str(), args.spike.as_deref()), ("gen", "T-0001,T-0002", Some("x.md")));
        assert_eq!((args.task.as_deref(), args.repo.as_deref(), args.slot), (Some("t1"), Some("code"), Some(2)));
        let BoardCommand::Cluster(ClusterCommand::Show { name }) = board(&["cluster", "show", "C-gen"]) else { panic!() };
        assert_eq!(name, "C-gen");
        assert_eq!(board(&["cluster", "show", "gen"]).name(), "cluster show");
    }

    /// `--tickets` 는 필수이고 이름 위치 인자도 필수다. 하위 명령 없는 `cluster` 와 `replan` 은 인자 오류다.
    #[test]
    fn r404_cluster_rejections_are_usage_errors() {
        for args in [&["board", "cluster", "new", "gen"][..], &["board", "cluster", "new"], &["board", "cluster"], &["board", "cluster", "replan", "x"], &["board", "cluster", "show"]] {
            assert_eq!(error_code(args), 2, "{args:?}");
        }
        assert_eq!(error_code(&["board", "cluster", "new", "g", "--tickets", "T-1", "--slot", "x"]), 2);
    }

    #[test]
    fn r404_section_add_role_choices_come_from_the_role_table() {
        for (role, _) in ROLE_LABELS.iter().filter(|(role, _)| *role != ADDITIONAL_REVIEWER_ROLE) {
            let BoardCommand::SectionAdd(args) = board(&["section-add", "T-0001", "--role", role]) else { panic!() };
            assert_eq!((args.id.as_str(), args.role.as_str(), args.label), ("T-0001", *role, None));
        }
        assert_eq!(error_code(&["board", "section-add", "T-0001", "--role", ADDITIONAL_REVIEWER_ROLE]), 2);
        let BoardCommand::SectionAdd(args) = board(&["section-add", "T-0001", "--role", "developer", "--label", ""]) else { panic!() };
        assert_eq!(args.label.as_deref(), Some(""));
        assert_eq!(error_code(&["board", "section-add", "T-0001", "--role", "pm"]), 2);
        assert_eq!(error_code(&["board", "section-add", "T-0001"]), 2);
    }

    #[test]
    fn r404_regression_and_live_test_actions() {
        let BoardCommand::Regression(args) = board(&["regression", "check", "--cwd", "", "--task", "t1"]) else { panic!() };
        assert_eq!((args.action, args.cwd.as_deref(), args.task.as_deref()), (RegressionAction::Check, Some(""), Some("t1")));
        let BoardCommand::Regression(args) = board(&["regression", "run"]) else { panic!() };
        assert_eq!((args.action, args.cwd, args.repo, args.slot), (RegressionAction::Run, None, None, None));
        let BoardCommand::LiveTest(args) = board(&["live-test", "check", "--rev", "abc", "--cwd", "x"]) else { panic!() };
        assert_eq!((args.action, args.rev.as_deref(), args.cwd.as_deref()), (LiveTestAction::Check, Some("abc"), Some("x")));
        let BoardCommand::LiveTest(args) = board(&["live-test", "record", "--repo", "", "--slot", "0"]) else { panic!() };
        assert_eq!((args.action, args.repo.as_deref(), args.slot), (LiveTestAction::Record, Some(""), Some(0)));
        for args in [&["board", "regression"][..], &["board", "regression", "go"], &["board", "live-test"], &["board", "live-test", "run"]] {
            assert_eq!(error_code(args), 2, "{args:?}");
        }
    }

    /// 기계 입력 진입(R7-07) — 전역 `--home` 값을 건너뛰고 첫 두 낱말로 고른다.
    #[test]
    fn machine_entry_skips_the_global_home_value() {
        let words = |args: &[&str]| machine_entry(&argv(args));
        for args in [
            &["hook", "claude", "ctx"][..],
            &["--home", "x", "hook", "claude", "ctx"],
            &["--home=x", "hook", "codex", "PreToolUse"],
            &["--home", "hook", "hook", "opencode", "context"],
            &["hook", "opencode", "tool"],
        ] {
            assert!(words(args), "{args:?}");
        }
        for args in [&["hook", "git", "pre-push"][..], &["board", "list"], &["--home", "x", "board", "lint"], &["--home", "x"], &[], &["config", "hook"]] {
            assert!(!words(args), "{args:?}");
        }
    }

    fn harness(args: &[&str]) -> crate::hook::HarnessHook {
        let mut full = vec!["hook"];
        full.extend(args);
        match parse(argv(&full)).unwrap_or_else(|e| panic!("{args:?}: {e}")).command {
            PmCommand::Hook(crate::hook_git::HookCommand::Harness(hook)) => hook,
            _ => panic!("하네스 훅이 아니다"),
        }
    }

    #[test]
    fn harness_hooks_take_any_claude_name_and_require_the_codex_event() {
        use crate::hook::HarnessHook;
        assert_eq!(harness(&["claude", "ctx"]), HarnessHook::Claude { name: "ctx".into() });
        assert_eq!(harness(&["claude", "nope"]), HarnessHook::Claude { name: "nope".into() });
        assert_eq!(harness(&["codex", "Stop"]), HarnessHook::Codex { event: "Stop".into() });
        for name in pm_core::hook_rules::OPENCODE_HOOK_NAMES {
            assert_eq!(harness(&["opencode", name]), HarnessHook::Opencode { name: name.into() });
        }
        assert_eq!(error_code(&["hook", "opencode"]), 2);
        assert_eq!(error_code(&["hook", "opencode", "nope"]), 2);
        assert_eq!(error_code(&["hook", "codex"]), 2);
        assert_eq!(error_code(&["hook", "claude"]), 2);
        assert_eq!(error_code(&["hook", "opencode", "tool", "context"]), 2);
    }

    /// AT-008: `pm desktop` 은 인자 없는 최상위 명령이고(뿌리 `--home` 은 받는다), `desktop` 뒤 인자와 지운 관리자 하위 명령(config 아래)은 해석 오류다.
    #[test]
    fn desktop_takes_no_arguments_and_the_old_subcommand_is_gone() {
        assert!(matches!(parse(argv(&["desktop"])).unwrap().command, PmCommand::Desktop));
        assert!(matches!(parse(argv(&["--home", "h", "desktop"])).unwrap().command, PmCommand::Desktop));
        for args in [&["desktop", "x"][..], &["desktop", "--force"], &["config", "manager"]] {
            assert_eq!(error_code(args), 2, "{args:?}");
        }
    }

    /// AT-008: 명령 갈래 — 훅 진입의 닫힌 목록은 훅, 갱신·설치·키 표와 관리자 앱이 스스로 되풀이해 부르는 조회는 그대로, 사람이 부르는
    /// 나머지는 맞춤.
    #[test]
    fn branch_marks_hook_plain_and_sync_entries() {
        let branch = |args: &[&str]| parse(argv(args)).unwrap_or_else(|e| panic!("{args:?}: {e}")).command.branch();
        for args in [
            &["hook", "git", "pre-commit", "--repo", "r"][..],
            &["hook", "claude", "ctx"],
            &["hook", "opencode", "tool"],
        ] {
            assert_eq!(branch(args), CommandBranch::Hook, "{args:?}");
        }
        for args in [
            &["update"][..],
            &["update", "--check"],
            &["config", "update"],
            &["config", "status"],
            &["config", "status", "--json"],
            &["config", "status", "--json", "--with-board"],
            &["config", "status", "--json", "--with-remote"],
            &["config", "delegate", "models", "--harness=claude", "--json"],
            &["session", "list"],
            &["session", "list", "--json"],
            &["import", "--new", "x"],
            &["import"],
            &["local-conf", "--keys"],
            &["config", "repo"],
            &["desktop"],
            &["--home", "h", "desktop"],
        ] {
            assert_eq!(branch(args), CommandBranch::Plain, "{args:?}");
        }
        for args in [&["board", "list"][..], &["log", "tail"], &["config", "whoami"], &["clean-tmp", "x"], &["bootstrap", "--task", "t"],
            &["session"], &["session", "end", "developer"], &["session", "rename", "developer-a", "developer-b"], &["board", "reid", "T-1=T-2", "--dry-run"]] {
            assert_eq!(branch(args), CommandBranch::Sync, "{args:?}");
        }
    }
}
