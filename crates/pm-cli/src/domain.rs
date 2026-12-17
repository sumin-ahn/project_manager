//! `pm domain list|affected|capture|capture-draft|coverage|lint` (Python `cli/domain_cmd.py`).
//!
//! 명령마다 `DocCtx` 하나를 만든다(Python `_repository_query_batch` 의 한 조회 묶음). Python 판과 다른 곳(R5-02 설계 10장):
//! `--ticket`·`--tickets` 의 touch 좌표가 틀리면 안내 뒤 빼기가 아니라 엔진 오류(다른 동작 16), capture-draft 의 `--slug` 는 ADR
//! slug 규칙으로 검사하고 있는 초안은 덮어쓰지 않는다(17), covers 는 흐름 꼴(18), 출처 표기·안내 블록 실패는 엔진 오류(19),
//! 표준 입력은 UTF-8(20). 슬롯 접두 사전 판정(`_has_worktree_touch_prefix`)은 없다(25). PM 홈이 git 저장소가 아니면 covers 가 있는
//! 페이지의 낡음 판정을 얻지 못해 list·affected·capture 가 엔진 오류다(Python 은 표시 없이 그 줄을 찍는다, 다른 동작 27).
//! capture-draft 는 끝 줄바꿈이 붙은 slug(28)와 빈 `--slug ""`(29)를 rc 2 로 거절한다.

use crate::cli::{flag, value, PmCommand};
use clap::{ArgAction, ArgGroup, ArgMatches, Command};
use pm_core::adr_rules::validate_slug;
use pm_core::doc_coverage_rules::claim_intent_count;
use pm_core::doc_drafts::DEFAULT_DRAFT_TYPE;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::doc_affected::{directory_touch_location, files_for_directory_touch_in, pages_for_touches, touch_checkout, uncovered_path_groups};
use pm_infra::doc_coverage::{coverage_readme_text, coverage_report, CoverageStatus, DOMAIN_COVERAGE_EXEMPTIONS};
use pm_infra::doc_lint::{lint_pages, OVERSIZED_LINES};
use pm_infra::doc_page_store::{load_error, load_pages, write_draft_page, DraftInput, Page};
use pm_infra::doc_staleness::page_stale;
use pm_infra::freshness_lint::{freshness_owner_repo, DocCtx};
use pm_infra::paths::{display, domain_dir, engine_manifest};
use pm_infra::repo_coordinates::{normalize_repo_path, RepoCoordError, RepoPath};
use pm_infra::ticket_store::{find_ticket, load_ticket, FindTicketError};
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::PathBuf;

/// 하위 명령 이름.
pub const DOMAIN_COMMAND: &str = "domain";
/// capture 가 폴더 touch 하나에서 보이는 빈틈 상한(`--all-gaps` 면 전부).
const DIRECTORY_GAP_DISPLAY_LIMIT: usize = 15;
const DRAFT_TYPES: [&str; 3] = ["concept", "guide", "research"];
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

/// `pm domain capture-draft` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureDraftArgs {
    pub title: String,
    pub ptype: String,
    pub covers: Option<String>,
    pub slug: Option<String>,
    pub source: Option<String>,
}

/// `pm domain …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainCommand {
    List,
    Affected(AffectedTarget),
    Capture { target: CaptureTarget, all_gaps: bool },
    CaptureDraft(CaptureDraftArgs),
    Coverage,
    Lint,
}

pub fn domain_command() -> Command {
    let affected = Command::new("affected")
        .about("ticket touches ∩ domain covers — 영향받는 domain 페이지 (title · covers)")
        .arg(value("ticket").long("ticket").value_name("T-NNNN").help("이 ticket 의 frontmatter touches 로 영향 페이지를 찾는다"))
        .arg(value("touches").long("touches").value_name("a,b,c").help("콤마분리 경로 목록으로 영향 페이지를 찾는다 (--ticket 대안)"))
        .group(ArgGroup::new("target").args(["ticket", "touches"]).required(true));
    let capture = Command::new("capture")
        .about("채록 — 세션이 건드린 코드의 담당 페이지(갱신 검토)+coverage gap (read-only·exit 0)")
        .arg(
            value("tickets")
                .long("tickets")
                .value_name("T-NNNN")
                .num_args(1..)
                .action(ArgAction::Set)
                .help("이 세션 완료 ticket 들 — 공백 나열·콤마분리 둘 다 수용"),
        )
        .arg(value("touches").long("touches").value_name("a,b,c").help("콤마분리 경로 목록으로 채록 대상을 띄운다 (--tickets 대안)"))
        .arg(flag("all_gaps", "all-gaps").help("디렉토리 touch의 coverage gap도 접지 않고 전체 표시한다."))
        .group(ArgGroup::new("target").args(["tickets", "touches"]).required(true));
    let draft = Command::new("capture-draft")
        .about("researcher 조사 prose → domain 초안 scaffold (status:draft·git 무조작·사람 검토)")
        .arg(value("title").long("title").value_name("제목").required(true).help("draft 페이지 제목"))
        .arg(value("type").long("type").value_parser(DRAFT_TYPES).default_value(DEFAULT_DRAFT_TYPE).help("페이지 type"))
        .arg(value("covers").long("covers").value_name("a/**,b/**").help("담당 코드 글롭(콤마분리)"))
        .arg(value("slug").long("slug").value_name("kebab").help("파일 슬러그(미지정 시 --title 에서 도출)"))
        .arg(value("source").long("source").value_name("file|-").help("조사 prose 입력 — 파일 경로·`-`=stdin"));
    Command::new(DOMAIN_COMMAND)
        .about("domain 페이지 covers 인덱스.")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(Command::new("list").about("domain 페이지 목록 (title · type · covers · updated)"))
        .subcommand(affected)
        .subcommand(capture)
        .subcommand(draft)
        .subcommand(Command::new("coverage").about("engine.manifest 출하 도구의 domain covers·면제·gap 기계 집계 (read-only·exit 0)"))
        .subcommand(Command::new("lint").about("domain lint — freshness+coverage finding (advisory·exit 0)"))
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
        "capture-draft" => DomainCommand::CaptureDraft(CaptureDraftArgs {
            title: text(m, "title").expect("필수 인자"),
            ptype: text(m, "type").expect("기본값이 있다"),
            covers: text(m, "covers"),
            slug: text(m, "slug"),
            source: text(m, "source"),
        }),
        "coverage" => DomainCommand::Coverage,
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
        DomainCommand::CaptureDraft(args) => cmd_capture_draft(ctx, args),
        DomainCommand::Coverage => cmd_coverage(&doc),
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

/// `_touches_from_ticket` — 티켓 머리말 `touches`(글이면 하나, 목록이면 글 원소만, 앞뒤 공백 떼고 빈 것 제외). 없는 티켓·깨진
/// 티켓은 엔진 오류다.
fn touches_from_ticket(doc: &DocCtx, ticket: &str) -> Result<Vec<String>, EngineError> {
    let path = match find_ticket(doc.home, ticket, doc.out) {
        Ok((_, path)) => path,
        Err(FindTicketError::NotFound(message)) => return Err(EngineError::new("FileNotFoundError", message)),
        Err(FindTicketError::Engine(error)) => return Err(error),
    };
    let (fm, _) = load_ticket(&path).map_err(load_error)?;
    Ok(match fm.get("touches") {
        Some(Value::Str(touch)) => Some(py_strip(touch).to_string()).filter(|touch| !touch.is_empty()).into_iter().collect(),
        Some(Value::Seq(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(py_strip).filter(|touch| !touch.is_empty()).map(str::to_string))
            .collect(),
        _ => Vec::new(),
    })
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

fn cmd_capture_draft(ctx: &Ctx, args: &CaptureDraftArgs) -> Result<Exit, PmError> {
    // 준 `--slug` 는 빈 글이어도 검사한다(Python 은 빈 글을 지정하지 않은 것으로 읽는다, 다른 동작 29).
    if let Some(slug) = args.slug.as_deref() {
        if let Err(error) = validate_slug(slug) {
            ctx.out.err_line(&format!("[중단] {error}"));
            return Ok(Exit::UsageError);
        }
    }
    let draft = DraftInput {
        title: args.title.clone(),
        ptype: args.ptype.clone(),
        covers: args.covers.as_deref().map(split_commas).unwrap_or_default(),
        slug: args.slug.clone(),
        source: args.source.clone(),
    };
    let today = today_local(ctx.clock)?;
    let written = write_draft_page(&ctx.home, ctx.cwd, &draft, &domain_dir(&ctx.home), &today, &mut std::io::stdin().lock())?;
    let path: PathBuf = match written {
        Ok(path) => path,
        Err(error) => {
            ctx.out.err_line(&format!("domain: capture-draft 실패 — source 읽기/쓰기 오류: {error}"));
            return Ok(Exit::Rejected);
        }
    };
    ctx.out.line(&format!("draft 생성: {}", display(&path)));
    ctx.out.line("  status: draft (index 제외 — affected/lint/recall 안 보임).");
    ctx.out.line("  promote(정식화·사람 손): frontmatter status:draft 제거 + 파일명 .draft.md→.md rename + git add.");
    Ok(Exit::Success)
}

fn cmd_coverage(doc: &DocCtx) -> Result<Exit, PmError> {
    let domain = domain_dir(doc.home);
    let pages = pages_of(doc)?;
    let exemptions: Vec<(String, Option<String>)> =
        DOMAIN_COVERAGE_EXEMPTIONS.iter().map(|(path, reason)| (path.to_string(), Some(reason.to_string()))).collect();
    let report = coverage_report(doc, &pages, &domain, &engine_manifest(doc.home), &exemptions)?;
    if matches!(report.status, CoverageStatus::Skipped | CoverageStatus::Error) {
        doc.out.line(&format!("domain coverage: {} — {}", report.status.name(), report.reason.as_deref().unwrap_or("None")));
        return Ok(Exit::Success);
    }
    let out = doc.out;
    out.line("domain coverage (denominator: engine.manifest shipped Python tools)");
    if !coverage_readme_text(&domain)?.is_some_and(|body| claim_intent_count(&body) > 0) {
        out.line("  claim: none (이 트리는 coverage 미주장; 아래 집계는 진단 전용)");
    }
    out.line(&format!("  tools: {}", report.tools.len()));
    out.line(&format!("  covered: {}", report.covered.len()));
    out.line(&format!("  exempt: {}", report.exemptions.len()));
    out.line(&format!("  gaps: {}", report.gaps.len()));
    out.line(&format!("  status: {}", report.status.name()));
    if !report.exemptions.is_empty() {
        out.line("  exemptions:");
        for (path, reason) in &report.exemptions {
            out.line(&format!("    {path} — {reason}"));
        }
    }
    if !report.gaps.is_empty() {
        out.line("  coverage gaps:");
        for path in &report.gaps {
            out.line(&format!("    {path}"));
        }
    }
    if !report.exemption_errors.is_empty() {
        out.line("  invalid exemptions:");
        for detail in &report.exemption_errors {
            out.line(&format!("    {detail}"));
        }
    }
    Ok(Exit::Success)
}

fn cmd_lint(doc: &DocCtx) -> Result<Exit, PmError> {
    let domain = domain_dir(doc.home);
    let pages = pages_of(doc)?;
    let owner_repo = |page: &Page| -> Result<Option<PathBuf>, EngineError> { Ok(freshness_owner_repo(doc, &page.repo)?.ok()) };
    let findings = lint_pages(doc, &pages, &owner_repo, OVERSIZED_LINES, None, &domain, &engine_manifest(doc.home))?;
    if findings.is_empty() {
        doc.out.line("✓ domain freshness 양호 (coverage 포함·미주장 시 검사 제외)");
        return Ok(Exit::Success);
    }
    for (kind, page, detail) in &findings {
        doc.out.line(&format!("  {kind}  ·  {page}  ·  {detail}"));
    }
    Ok(Exit::Success)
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

    /// 대상 그룹(필수·함께면 2), `--tickets` 빈칸 나열, capture-draft 기본값(설계 5절).
    #[test]
    fn arguments_like_argparse() {
        assert_eq!(parsed(&["affected", "--ticket", "T-1"]).unwrap(), DomainCommand::Affected(AffectedTarget::Ticket("T-1".into())));
        for bad in [&["affected"][..], &["affected", "--ticket", "T-1", "--touches", "a"], &["capture"], &["capture", "--tickets"], &["capture-draft"], &["capture-draft", "--title", "t", "--type", "x"], &["bogus"], &[]] {
            assert_eq!(parsed(bad).unwrap_err().exit_code(), 2, "{bad:?}");
        }
        assert_eq!(
            parsed(&["capture", "--tickets", "T-1,T-2", "T-3", "--all-gaps"]).unwrap(),
            DomainCommand::Capture { target: CaptureTarget::Tickets(vec!["T-1,T-2".into(), "T-3".into()]), all_gaps: true }
        );
        assert_eq!(
            parsed(&["capture-draft", "--title", "t"]).unwrap(),
            DomainCommand::CaptureDraft(CaptureDraftArgs { title: "t".into(), ptype: "research".into(), covers: None, slug: None, source: None })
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
            ("GIT_CONFIG_GLOBAL", std::ffi::OsString::from(if cfg!(windows) { "NUL" } else { "/dev/null" })),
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
