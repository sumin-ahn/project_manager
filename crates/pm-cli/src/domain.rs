//! `pm domain list|affected|capture|lint` (Python `cli/domain_cmd.py`).
//!
//! 명령마다 `DocCtx` 하나를 만든다(Python `_repository_query_batch` 의 한 조회 묶음). Python 판과 다른 곳(R5-02 설계 10장):
//! `--ticket`·`--tickets` 의 touch 좌표가 틀리면 안내 뒤 빼기가 아니라 엔진 오류(다른 동작 16)다.
//! 슬롯 접두 사전 판정(`_has_worktree_touch_prefix`)은 없다(25). PM 홈이 git 저장소가 아니면 covers 가 있는
//! 페이지의 낡음 판정을 얻지 못해 list·affected·capture 가 엔진 오류다(Python 은 표시 없이 그 줄을 찍는다, 다른 동작 27).

use crate::cli::{flag, value, PmCommand};
use clap::{ArgAction, ArgGroup, ArgMatches, Command};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::doc_affected::{directory_touch_location, files_for_directory_touch_in, pages_for_touches, touch_checkout, uncovered_path_groups};
use pm_infra::doc_lint::{lint_modules, lint_pages, page_label, unresolved_owner_detail, ModuleLint, KIND_DOMAIN_UNVERIFIABLE, OVERSIZED_LINES};
use pm_infra::doc_page_store::{load_error, load_pages, Page};
use pm_infra::doc_staleness::page_stale;
use pm_infra::finish_store::touches_of;
use pm_infra::freshness_lint::{freshness_owner_repo, DocCtx};
use pm_infra::paths::domain_dir;
use pm_infra::repo_coordinates::{normalize_repo_path, RepoCoordError, RepoPath};
use pm_infra::ticket_store::{find_ticket, load_ticket, FindTicketError};
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::PathBuf;

/// 하위 명령 이름.
pub const DOMAIN_COMMAND: &str = "domain";
/// capture 가 폴더 touch 하나에서 보이는 빈틈 상한(`--all-gaps` 면 전부).
const DIRECTORY_GAP_DISPLAY_LIMIT: usize = 15;
const STALE_MARK: &str = "⚠ ";
const FRESH_MARK: &str = "  ";
const CAPTURE_REPLACE_NOTE: &str = "  ※ 갱신 = 현재-진실을 *교체*(지금 유효한 서술로 고쳐 쓰기). 세션별 차이를 덧붙이지 마라 — '언제 왜 바뀌었나'는 log/ADR 몫이고 페이지는 링크만 건다(domain lint `history` 기준).";

/// `pm domain affected` 의 대상.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AffectedTarget {
    Ticket(String),
    Touches(String),
}

/// `pm domain capture` 의 대상(`--tickets` 는 빈칸 나열 그대로).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureTarget {
    Tickets(Vec<String>),
    Touches(String),
}

/// `pm domain …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainCommand {
    List,
    Affected(AffectedTarget),
    Capture { target: CaptureTarget, all_gaps: bool },
    Lint,
}

pub fn domain_command() -> Command {
    let affected = Command::new("affected")
        .about("고칠 경로를 맡은 문서를 보인다.")
        .arg(value("ticket").long("ticket").value_name("T-NNNN").help("이 티켓의 touches 로 찾는다"))
        .arg(value("touches").long("touches").value_name("a,b,c").help("이 경로들로 찾는다. 여럿이면 쉼표로 나눈다"))
        .group(ArgGroup::new("target").args(["ticket", "touches"]).required(true));
    let capture = Command::new("capture")
        .about("고친 경로를 맡은 문서와, 맡은 문서가 없는 경로를 보인다.")
        .arg(
            value("tickets")
                .long("tickets")
                .value_name("T-NNNN")
                .num_args(1..)
                .action(ArgAction::Set)
                .help("이 티켓들의 touches 로 찾는다. 띄우거나 쉼표로 나눈다"),
        )
        .arg(value("touches").long("touches").value_name("a,b,c").help("이 경로들로 찾는다. 여럿이면 쉼표로 나눈다"))
        .arg(flag("all_gaps", "all-gaps").help("맡은 문서가 없는 경로를 줄이지 않고 모두 보인다"))
        .group(ArgGroup::new("target").args(["tickets", "touches"]).required(true));
    Command::new(DOMAIN_COMMAND)
        .about("모듈 문서와 주제 문서(domain)를 보고 낡은 것을 찾는다.")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(Command::new("list").about("문서마다의 제목, 종류, 맡은 경로, 고친 날을 보인다."))
        .subcommand(affected)
        .subcommand(capture)
        .subcommand(Command::new("lint").about("낡거나 너무 긴 문서와 모듈 문서의 문제를 보인다. 모듈 문서의 문제가 있으면 1 로 끝난다."))
}

fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

pub fn parse_domain(matches: &ArgMatches) -> PmCommand {
    let (name, m) = matches.subcommand().expect("domain 의 하위 명령은 필수");
    PmCommand::Domain(match name {
        "list" => DomainCommand::List,
        "affected" => DomainCommand::Affected(match text(m, "ticket") {
            Some(ticket) => AffectedTarget::Ticket(ticket),
            None => AffectedTarget::Touches(text(m, "touches").expect("그룹이 하나를 요구한다")),
        }),
        "capture" => DomainCommand::Capture {
            target: match m.get_many::<String>("tickets") {
                Some(tickets) => CaptureTarget::Tickets(tickets.cloned().collect()),
                None => CaptureTarget::Touches(text(m, "touches").expect("그룹이 하나를 요구한다")),
            },
            all_gaps: m.get_flag("all_gaps"),
        },
        "lint" => DomainCommand::Lint,
        other => unreachable!("정의하지 않은 domain 하위 명령: {other}"),
    })
}

pub fn run_domain(ctx: &Ctx, command: &DomainCommand) -> Result<Exit, PmError> {
    let doc = DocCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
    match command {
        DomainCommand::List => cmd_list(&doc),
        DomainCommand::Affected(target) => cmd_affected(&doc, target),
        DomainCommand::Capture { target, all_gaps } => cmd_capture(&doc, target, *all_gaps),
        DomainCommand::Lint => cmd_lint(&doc),
    }
}

/// `--touches a,b,c` — 쉼표로 나눠 앞뒤 공백을 떼고 빈 조각을 뺀다.
fn split_commas(text: &str) -> Vec<String> {
    text.split(',').map(py_strip).filter(|part| !part.is_empty()).map(str::to_string).collect()
}

fn pages_of(doc: &DocCtx) -> Result<Vec<Page>, EngineError> {
    load_pages(&domain_dir(doc.home), doc.out)
}

/// `_stale_marker` — 소유 저장소에서 판정해 낡았으면 `⚠ `, 아니거나 판정 불가면 빈칸 둘.
fn stale_marker(doc: &DocCtx, page: &Page) -> Result<&'static str, EngineError> {
    let repo = freshness_owner_repo(doc, &page.repo)?.ok();
    Ok(if page_stale(doc, page, repo.as_deref())? == Some(true) { STALE_MARK } else { FRESH_MARK })
}

/// `",".join(page["covers"])`.
fn covers_text(page: &Page) -> String {
    page.covers.join(",")
}

/// `page[...] or ""` 의 Python `str`.
fn or_empty(value: &Value) -> String {
    if value.truthy() { py_str(value) } else { String::new() }
}

fn cmd_list(doc: &DocCtx) -> Result<Exit, PmError> {
    let pages = pages_of(doc)?;
    if pages.is_empty() {
        doc.out.line("(domain 페이지 없음)");
        return Ok(Exit::Success);
    }
    for page in &pages {
        let marker = stale_marker(doc, page)?;
        doc.out.line(&format!(
            "{marker}{}  ·  {}  ·  {}  ·  {}",
            py_str(&page.title),
            py_str(&page.page_type),
            covers_text(page),
            or_empty(&page.updated)
        ));
    }
    Ok(Exit::Success)
}

/// `_touches_from_ticket` — 티켓 머리말 `touches`. 없는 티켓, 깨진 티켓, 꼴이 틀린 값은 엔진 오류다.
fn touches_from_ticket(doc: &DocCtx, ticket: &str) -> Result<Vec<String>, EngineError> {
    let path = match find_ticket(doc.home, ticket, doc.out) {
        Ok((_, path)) => path,
        Err(FindTicketError::NotFound(message) | FindTicketError::Duplicate(message)) => return Err(EngineError::new("OS 오류", message)),
        Err(FindTicketError::Engine(error)) => return Err(error),
    };
    let (fm, _) = load_ticket(&path).map_err(load_error)?;
    touches_of(&path, &fm)
}

/// `_touches_from_tickets` — 쉼표로 나눈 티켓마다 touches 를 처음 나온 차례로 합친다(같은 글은 하나).
fn touches_from_tickets(doc: &DocCtx, tickets: &str) -> Result<Vec<String>, EngineError> {
    let mut out: Vec<String> = Vec::new();
    for ticket in tickets.split(',').map(py_strip).filter(|ticket| !ticket.is_empty()) {
        for touch in touches_from_ticket(doc, ticket)? {
            if !out.contains(&touch) {
                out.push(touch);
            }
        }
    }
    Ok(out)
}

/// 티켓 touch 좌표 정규화 결과 — 대여 기록·슬롯 폴더를 읽지 못하면 그 오류 글(명령이 rc 1 로 보고).
enum Normalized {
    Paths(Vec<RepoPath>),
    Unreadable(String),
}

/// `_normalize_ticket_touches` — touch 마다 `normalize_repo_path`. 좌표 오류는 엔진 오류(다른 동작 16).
fn normalize_ticket_touches(doc: &DocCtx, touches: &[String]) -> Result<Normalized, EngineError> {
    let mut normalized = Vec::new();
    for touch in touches {
        match normalize_repo_path(touch, &doc.home.root) {
            Ok(path) => normalized.push(path),
            Err(RepoCoordError::Coordinate(reason)) => {
                return Err(EngineError::new("RepoCoordinateError", format!("touch {} 좌표 정규화 실패 — {reason}", py_repr_str(touch))))
            }
            Err(RepoCoordError::Engine(error)) => return Ok(Normalized::Unreadable(error.detail)),
        }
    }
    Ok(Normalized::Paths(normalized))
}

fn plain(touches: Vec<String>) -> Vec<RepoPath> {
    touches.into_iter().map(RepoPath::Plain).collect()
}

fn cmd_affected(doc: &DocCtx, target: &AffectedTarget) -> Result<Exit, PmError> {
    let touches = match target {
        AffectedTarget::Ticket(ticket) => match normalize_ticket_touches(doc, &touches_from_ticket(doc, ticket)?)? {
            Normalized::Paths(paths) => paths,
            Normalized::Unreadable(reason) => {
                doc.out.err_line(&format!("domain: ticket {ticket} touches 좌표 정규화 실패 — {reason}"));
                return Ok(Exit::Rejected);
            }
        },
        AffectedTarget::Touches(text) => plain(split_commas(text)),
    };
    let pages = pages_of(doc)?;
    let affected = pages_for_touches(doc, &touches, &pages)?;
    if affected.is_empty() {
        doc.out.line("(영향 domain 페이지 없음)");
        return Ok(Exit::Success);
    }
    for page in affected {
        let marker = stale_marker(doc, page)?;
        doc.out.line(&format!("{marker}{}  ·  {}", py_str(&page.title), covers_text(page)));
    }
    Ok(Exit::Success)
}

/// affected·빈틈이 모두 0 일 때 펼친 판정 대상이 있으면 "판정 불일치 의심" 글(없으면 None).
fn judgment_mismatch(doc: &DocCtx, touches: &[RepoPath]) -> Result<Option<String>, EngineError> {
    let mut targets = 0usize;
    let mut expanded_files = 0usize;
    let mut expanded_directory = false;
    for touch in touches {
        let text = touch.as_str();
        let stripped = py_strip(text);
        if stripped.is_empty() {
            continue;
        }
        let stripped_touch;
        let touch = if stripped == text {
            touch
        } else {
            stripped_touch = RepoPath::Plain(stripped.to_string());
            &stripped_touch
        };
        let (checkout, relative) = touch_checkout(doc, touch);
        let directory = directory_touch_location(&checkout, relative)?.is_some();
        let expanded = files_for_directory_touch_in(doc, &checkout, relative)?;
        targets += expanded.len();
        if directory {
            expanded_directory = true;
            expanded_files += expanded.len();
        }
    }
    if touches.is_empty() || targets == 0 {
        return Ok(None);
    }
    let expansion = if expanded_directory { format!(", 전개된 파일 {expanded_files}개") } else { String::new() };
    Ok(Some(format!(
        "domain: capture 판정 불일치 의심 — touch {}개{expansion}, 판정 대상 {targets}개인데 affected·coverage gap 모두 0개",
        touches.len()
    )))
}

fn cmd_capture(doc: &DocCtx, target: &CaptureTarget, all_gaps: bool) -> Result<Exit, PmError> {
    let touches = match target {
        CaptureTarget::Tickets(tickets) => match normalize_ticket_touches(doc, &touches_from_tickets(doc, &tickets.join(","))?)? {
            Normalized::Paths(paths) => paths,
            Normalized::Unreadable(reason) => {
                doc.out.err_line(&format!("domain: tickets touches 좌표 정규화 실패 — {reason}"));
                return Ok(Exit::Rejected);
            }
        },
        CaptureTarget::Touches(text) => plain(split_commas(text)),
    };
    let pages = pages_of(doc)?;
    let affected = pages_for_touches(doc, &touches, &pages)?;
    let groups = uncovered_path_groups(doc, &touches, &pages)?;
    let has_gaps = groups.iter().any(|(_, paths)| !paths.is_empty());
    if affected.is_empty() && !has_gaps {
        let line = judgment_mismatch(doc, &touches)?.unwrap_or_else(|| "(채록할 domain 변화 없음)".to_string());
        doc.out.line(&line);
        return Ok(Exit::Success);
    }
    if !affected.is_empty() {
        doc.out.line("영향 페이지 (갱신 검토):");
        doc.out.line(CAPTURE_REPLACE_NOTE);
        for page in affected {
            let marker = stale_marker(doc, page)?;
            doc.out.line(&format!("  {marker}{}  ·  {}", py_str(&page.title), covers_text(page)));
        }
    }
    if has_gaps {
        doc.out.line("coverage gap (후보 신규 페이지 — 담당 covers 없음):");
        for (touch, paths) in &groups {
            let visible = if !all_gaps && paths.len() > DIRECTORY_GAP_DISPLAY_LIMIT { &paths[..DIRECTORY_GAP_DISPLAY_LIMIT] } else { &paths[..] };
            for path in visible {
                doc.out.line(&format!("  {path}"));
            }
            let hidden = paths.len() - visible.len();
            if hidden > 0 {
                doc.out.line(&format!("  … 외 {hidden}개 (총 {}개) — 디렉토리 {touch}", paths.len()));
            }
        }
    }
    Ok(Exit::Success)
}

fn cmd_lint(doc: &DocCtx) -> Result<Exit, PmError> {
    let pages = pages_of(doc)?;
    let owner_repo = |page: &Page| -> Result<Option<PathBuf>, EngineError> { Ok(freshness_owner_repo(doc, &page.repo)?.ok()) };
    let findings = lint_pages(doc, &pages, &owner_repo, OVERSIZED_LINES)?;
    let modules = lint_modules(doc)?;
    let mut unresolved = Vec::new();
    for page in pages.iter().filter(|page| page.covers.iter().any(|glob| !glob.trim().is_empty())) {
        if let Err(reason) = freshness_owner_repo(doc, &page.repo)? {
            unresolved.push((page_label(page), unresolved_owner_detail(doc, &page.repo, &reason)?));
        }
    }
    if findings.is_empty() && unresolved.is_empty() && modules == ModuleLint::default() {
        doc.out.line("✓ domain freshness 양호");
        return Ok(Exit::Success);
    }
    for (kind, page, detail) in &findings {
        doc.out.line(&format!("  {kind}  ·  {page}  ·  {detail}"));
    }
    for (page, detail) in &unresolved {
        doc.out.line(&format!("  {KIND_DOMAIN_UNVERIFIABLE}  ·  {page}  ·  {detail}"));
    }
    for problem in &modules.problems {
        doc.out.line(&format!("  {}  ·  {}  ·  {}", problem.kind, problem.path, problem.text));
    }
    for (path, reason) in &modules.unchecked {
        doc.out.line(&format!("  module-unchecked  ·  {path}  ·  {reason}"));
    }
    Ok(if modules.problems.is_empty() { Exit::Success } else { Exit::Rejected })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<DomainCommand, clap::Error> {
        let argv = ["pm", DOMAIN_COMMAND].iter().chain(args).map(std::ffi::OsString::from);
        match crate::cli::parse(argv)?.command {
            PmCommand::Domain(command) => Ok(command),
            _ => panic!("domain 이 아니다"),
        }
    }

    /// 대상 그룹(필수·함께면 2), `--tickets` 빈칸 나열(설계 5절).
    #[test]
    fn arguments_like_argparse() {
        assert_eq!(parsed(&["affected", "--ticket", "T-1"]).unwrap(), DomainCommand::Affected(AffectedTarget::Ticket("T-1".into())));
        for bad in [&["affected"][..], &["affected", "--ticket", "T-1", "--touches", "a"], &["capture"], &["capture", "--tickets"], &["capture-draft", "--title", "t"], &["bogus"], &[]] {
            assert_eq!(parsed(bad).unwrap_err().exit_code(), 2, "{bad:?}");
        }
        assert_eq!(
            parsed(&["capture", "--tickets", "T-1,T-2", "T-3", "--all-gaps"]).unwrap(),
            DomainCommand::Capture { target: CaptureTarget::Tickets(vec!["T-1,T-2".into(), "T-3".into()]), all_gaps: true }
        );
        assert_eq!(parsed(&["--help"]).unwrap_err().exit_code(), 0);
    }

    /// `test_capture_guard_remains_for_other_empty_judgment_inconsistencies` 바꿔 옮김 — 두 절을 0 으로 바꿔 끼우는 대신 그 갈래의 글
    /// 조립을 직접 부른다. 폴더 touch 는 펼친 파일 수를 함께 적고, 빈 폴더·touch 없음은 None 이다.
    #[test]
    fn capture_guard_remains_for_other_empty_judgment_inconsistencies() {
        let root = std::env::temp_dir().join(format!("pm-domain-guard-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("empty")).unwrap();
        std::fs::write(root.join("src").join("owned.py"), "# owned\n").unwrap();
        let home = pm_infra::paths::home_at(&root, None, None).unwrap();
        let env = pm_infra::env::Env::from_pairs([
            ("PATH", std::env::var_os("PATH").unwrap_or_default()),
            ("GIT_CEILING_DIRECTORIES", std::env::temp_dir().into_os_string()),
            ("HOME", root.join("no-gitconfig").into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", std::ffi::OsString::from("1")),
        ]);
        let sink = || pm_infra::out::Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: pm_infra::out::Encoding::Utf8 };
        let out = pm_infra::out::Out::new(sink(), sink());
        let git = pm_infra::git::RealGit::new(&env).unwrap();
        assert_eq!(pm_infra::git::GitRunner::run(&git, &root, &["init", "-q"], &[], None).unwrap().code, 0);
        let doc = DocCtx::new(&home, &env, &out, &git);
        let plain = |touch: &str| vec![RepoPath::Plain(touch.into())];
        let result = (
            judgment_mismatch(&doc, &plain("src")).unwrap(),
            judgment_mismatch(&doc, &plain("src/owned.py")).unwrap(),
            judgment_mismatch(&doc, &plain("empty")).unwrap(),
            judgment_mismatch(&doc, &[]).unwrap(),
        );
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            result,
            (
                Some("domain: capture 판정 불일치 의심 — touch 1개, 전개된 파일 1개, 판정 대상 1개인데 affected·coverage gap 모두 0개".to_string()),
                Some("domain: capture 판정 불일치 의심 — touch 1개, 판정 대상 1개인데 affected·coverage gap 모두 0개".to_string()),
                None,
                None
            )
        );
    }

    #[test]
    fn split_commas_drops_blanks() {
        assert_eq!(split_commas("src/a.py, docs/guide.md,,"), ["src/a.py", "docs/guide.md"]);
        assert!(split_commas(" ,").is_empty());
    }
}
