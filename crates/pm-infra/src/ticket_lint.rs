//! 티켓 보드 lint 전체 (Python `app/ticket_lint.py` 의 `lint_tickets` 와 파일을 읽는 검사들).
//!
//! 검사 28개를 Python 순서대로 돌린다. 명령 하나의 맥락(`LintCtx`)이 티켓 머리말(`TicketScan`), 설정 판독, wikilink 대상 파일의
//! 링크 조각, 스킬 이름, ADR 머리말을 처음 쓸 때 한 번 만들어 검사들이 함께 쓴다. 이 모듈의 검사는 git 을 부르지 않는다(git 은
//! 문서 신선도 검사의 `DocCtx` 만). 채택자 lint 훅 파일은 실행하지 않고 `removed_lint_hook_findings` 가 차단 finding 으로 알린다.

use crate::areas_lint::{lint_areas_duplicate_repo, lint_areas_merge_union, lint_areas_repo_unregistered};
use crate::codex_observation::scan_codex_observation_misses;
use crate::conf_lint::{
    lint_adapter_drift, lint_delegate, lint_local_conf, lint_local_conf_keys, lint_local_conf_readable, lint_local_conf_required, ConfRead,
};
use crate::doc_lint::{lint_domain, lint_domain_freshness};
use crate::env::Env;
use crate::freshness_lint::{lint_architecture_freshness, lint_status_freshness, DocCtx};
use crate::fs::{is_dir, FsError};
use crate::git::GitRunner;
use crate::out::Out;
use crate::paths::{hooks_dir, ideas_dir, rel_to_repo, tickets_dir};
use crate::render_lint::lint_render_leak;
use crate::stores::{rounds_dir, verify_rounds, RoundsLoadError, ROUND_TEMPORARY_PREFIX};
use crate::ticket_scan::{Scanned, TicketScan};
use crate::ticket_store::{all_clusters, cluster_tickets, find_ticket_exact, load_ticket_soft, name_order, record_id, sorted_glob};
use crate::wiki_lint::{lint_adr_author, lint_adr_lifecycle, lint_scopes, lint_status, AdrDoc};
use crate::wikilink_lint::{lint_unstable_refs, lint_wikilinks};
use pm_core::wikilink_rules::FileLinks;
use pm_core::board_dashboard::file_ticket_id;
use pm_core::body_lint::format_issues;
use pm_core::codex_observation::matcher_miss_finding;
use pm_core::design_rules::design_estimate_advisory;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::lint_report::{lint_hook_removed_finding, LintFinding};
use pm_core::platform::Os;
use pm_core::ticket_lint::{
    claim_residue_finding, cluster_duplicate_detail, cluster_member_missing_detail, dependency_findings, has_legacy_growth_markers,
    legacy_growth_finding, round_stray_detail, round_temporary_detail, round_unreadable_detail, DepTicket, KIND_CLUSTER_DUPLICATE,
    KIND_CLUSTER_MEMBER, KIND_ROUND_STRAY, KIND_ROUND_TEMPORARY, KIND_ROUND_UNREADABLE,
};
use pm_core::ticket_rules::{IDEA_STATUS_DIRS, STATUS_DIRS};
use pm_pycompat::pyfmt::{py_repr, py_str};
use pm_pycompat::pyyaml::Value;
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::path::Path;

/// 본문 검사가 보는 상태(살아 있는 티켓).
const BODY_STATUSES: [&str; 2] = ["open", "claimed"];
/// 구 역할 절 검사가 더 보는 초안 폴더.
const DRAFTS_STATUS: &str = ".drafts";
const OPEN_STATUS: &str = "open";
const IDEA_GLOB: &str = "[0-9]*.md";
const HOOK_GLOB: &str = "lint_*.py";
const IDEA_STATUS_KIND: &str = "idea-status";
/// Codex 관측 로그 폴더(클론별 작업 폴더 아래).
const DELEGATE_CHANNEL_DIR: &str = "delegate-channel";
/// Python 이 잡는 라운드 판정 실패 가운데 엔진 오류로 올라오는 종류.
const UNICODE_DECODE_ERROR: &str = "UnicodeDecodeError";

/// 명령 하나의 lint 맥락.
pub struct LintCtx<'a> {
    pub home: &'a Home,
    pub out: &'a Out,
    pub doc: DocCtx<'a>,
    pub scan: TicketScan<'a>,
    pub(crate) conf: OnceCell<ConfRead>,
    pub(crate) links: OnceCell<Vec<FileLinks>>,
    pub(crate) skills: OnceCell<Vec<String>>,
    pub(crate) adrs: OnceCell<Vec<AdrDoc>>,
}

impl<'a> LintCtx<'a> {
    pub fn new(home: &'a Home, env: &'a Env, out: &'a Out, git: &'a dyn GitRunner) -> LintCtx<'a> {
        LintCtx {
            home,
            out,
            doc: DocCtx::new(home, env, out, git),
            scan: TicketScan::new(home, out),
            conf: OnceCell::new(),
            links: OnceCell::new(),
            skills: OnceCell::new(),
            adrs: OnceCell::new(),
        }
    }
}

/// 처음 쓸 때 한 번 만드는 값(만들기 실패는 그대로 올린다).
pub(crate) fn cached<'c, T, E>(cell: &'c OnceCell<T>, make: impl FnOnce() -> Result<T, E>) -> Result<&'c T, E> {
    if cell.get().is_none() {
        let value = make()?;
        let _ = cell.set(value);
    }
    Ok(cell.get().expect("방금 채웠다"))
}

/// `fm.get("id") or 파일 이름` 의 글.
pub(crate) fn id_or_file_name(scanned: &Scanned) -> String {
    match scanned.fm.get("id") {
        Some(id) if id.truthy() => py_str(id),
        _ => scanned.file_name(),
    }
}

fn type_error(error: pm_core::ticket_rules::PyTypeError) -> EngineError {
    EngineError::new("TypeError", error.0)
}

/// 폴더 항목 이름(읽기 순서, 이름은 표시용으로 손실 변환). 없으면 빈 목록, 그 밖의 읽기 실패는 엔진 오류.
pub(crate) fn listed_names(dir: &Path) -> Result<Vec<String>, EngineError> {
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(error) if crate::fs::is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(FsError::io(error, dir).into()),
    };
    let mut names = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|error| EngineError::from(FsError::io(error, dir)))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

/// `lint_dependencies` — 키는 머리말 `id`, 없으면 파일 이름 ID(Python 은 `KeyError: 'id'`, 다른 동작 4).
pub fn lint_dependencies(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let tickets: Vec<DepTicket> = ctx
        .scan
        .scan(&STATUS_DIRS)?
        .into_iter()
        .map(|scanned| {
            let id = scanned.fm.get("id").cloned().unwrap_or_else(|| Value::Str(file_ticket_id(&scanned.file_name())));
            DepTicket { id, fm: scanned.fm }
        })
        .collect();
    dependency_findings(&tickets).map_err(type_error)
}

/// `lint_bodies` — 열린·잡힌 티켓의 형식 검사(사실 검사 없음)와 estimate 재유도.
pub fn lint_bodies(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let mut findings = Vec::new();
    for scanned in ctx.scan.scan(&BODY_STATUSES)? {
        let tid = id_or_file_name(&scanned);
        for issue in format_issues(&tid, &scanned.body, false, scanned.fm.get("design")) {
            findings.push(LintFinding::new(issue.tid, issue.kind, issue.detail));
        }
        let estimate = scanned.fm.get("estimate").unwrap_or(&Value::Null);
        let design = scanned.fm.get("design").unwrap_or(&Value::Null);
        for (label, kind, detail) in design_estimate_advisory(&tid, estimate, design) {
            findings.push(LintFinding::new(label, kind, detail));
        }
    }
    Ok(findings)
}

/// `lint_ideas` — 폴더와 머리말 `status` 가 다른 idea.
pub fn lint_ideas(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let mut findings = Vec::new();
    for status in IDEA_STATUS_DIRS {
        for path in sorted_glob(&ideas_dir(ctx.home).join(status), IDEA_GLOB)? {
            let Some((fm, _)) = load_ticket_soft(ctx.home, &path, ctx.out) else { continue };
            let label = match fm.get("id") {
                Some(id) if id.truthy() => py_str(id),
                _ => path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
            };
            let fm_status = fm.get("status").cloned().unwrap_or(Value::Null);
            if fm_status != Value::Str(status.to_string()) {
                findings.push(LintFinding::new(label, IDEA_STATUS_KIND, format!("in {status}/ but frontmatter status={}", py_repr(&fm_status))));
            }
        }
    }
    Ok(findings)
}

/// `lint_rounds` — 라운드 폴더 자리의 파일, 티켓마다 라운드 판정과 남은 임시 파일. 라운드 규칙 오류와 UTF-8 아님은 그 티켓만
/// `round-unreadable`, OS 실패는 엔진 오류(다른 동작 12).
pub fn lint_rounds(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let tickets = tickets_dir(ctx.home);
    let root = rounds_dir(&tickets);
    if !is_dir(&root)? {
        return Ok(Vec::new());
    }
    let mut names = listed_names(&root)?;
    names.sort_by_key(|name| name_order(Os::CURRENT, name));
    let mut findings = Vec::new();
    for name in names {
        let entry = root.join(&name);
        if !is_dir(&entry)? {
            findings.push(LintFinding::new(&name, KIND_ROUND_STRAY, round_stray_detail(&rel_to_repo(ctx.home, &entry))));
            continue;
        }
        match verify_rounds(&tickets, &name) {
            Ok(problems) => findings.extend(problems.into_iter().map(|problem| LintFinding::new(&name, problem.code, problem.detail))),
            Err(RoundsLoadError::Rounds(error)) => {
                findings.push(LintFinding::new(&name, KIND_ROUND_UNREADABLE, round_unreadable_detail(&error.0)));
                continue;
            }
            Err(RoundsLoadError::Engine(error)) if error.kind == UNICODE_DECODE_ERROR => {
                findings.push(LintFinding::new(&name, KIND_ROUND_UNREADABLE, round_unreadable_detail(&error.detail)));
                continue;
            }
            Err(RoundsLoadError::Engine(error)) => return Err(error),
        }
        let mut leftovers: Vec<String> = listed_names(&entry)?.into_iter().filter(|item| item.starts_with(ROUND_TEMPORARY_PREFIX)).collect();
        leftovers.sort();
        if !leftovers.is_empty() {
            findings.push(LintFinding::new(&name, KIND_ROUND_TEMPORARY, round_temporary_detail(&leftovers)));
        }
    }
    Ok(findings)
}

/// `lint_clusters` — 묶음 기록의 멤버 부재와 중복 귀속.
pub fn lint_clusters(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let clusters = all_clusters(ctx.home, ctx.out)?;
    let mut findings = Vec::new();
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for fm in &clusters {
        let cluster = record_id(fm);
        for tid in cluster_tickets(fm) {
            owners.entry(tid.clone()).or_default().push(cluster.clone());
            if find_ticket_exact(ctx.home, &tid)?.is_none() {
                findings.push(LintFinding::new(&cluster, KIND_CLUSTER_MEMBER, cluster_member_missing_detail(&tid)));
            }
        }
    }
    for (tid, mut declared) in owners {
        if declared.len() > 1 {
            declared.sort();
            findings.push(LintFinding::new(tid, KIND_CLUSTER_DUPLICATE, cluster_duplicate_detail(&declared)));
        }
    }
    Ok(findings)
}

/// `lint_legacy_growth_sections` — 상태 다섯과 초안의 본문에 남은 구 역할 절 주석.
pub fn lint_legacy_growth_sections(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let statuses: Vec<&str> = STATUS_DIRS.iter().copied().chain([DRAFTS_STATUS]).collect();
    Ok(ctx
        .scan
        .scan(&statuses)?
        .iter()
        .filter(|scanned| has_legacy_growth_markers(&scanned.body))
        .map(|scanned| legacy_growth_finding(&id_or_file_name(scanned)))
        .collect())
}

/// `lint_codex_delegate_observations` — 짝 없는 Codex `SubagentStart` 가 있으면 한 줄.
pub fn lint_codex_delegate_observations(ctx: &LintCtx) -> Result<Vec<LintFinding>, PmError> {
    let misses = scan_codex_observation_misses(&ctx.home.local_dir.join(DELEGATE_CHANNEL_DIR))?;
    Ok(matcher_miss_finding(&misses).into_iter().collect())
}

/// `lint_claim_identity` — 열린 티켓에 남은 소유 표시.
pub fn lint_claim_identity(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    Ok(ctx
        .scan
        .scan(&STATUS_DIRS)?
        .iter()
        .filter(|scanned| scanned.status == OPEN_STATUS)
        .filter_map(|scanned| claim_residue_finding(&scanned.fm))
        .collect())
}

/// `lint_tickets` — 검사 28개를 Python 순서대로.
pub fn lint_tickets(ctx: &LintCtx) -> Result<Vec<LintFinding>, PmError> {
    let mut findings = lint_dependencies(ctx)?;
    findings.extend(lint_bodies(ctx)?);
    findings.extend(lint_ideas(ctx)?);
    findings.extend(lint_status(ctx)?);
    findings.extend(lint_wikilinks(ctx)?);
    findings.extend(lint_unstable_refs(ctx)?);
    findings.extend(lint_scopes(ctx)?);
    findings.extend(lint_domain(&ctx.doc)?);
    findings.extend(lint_adr_lifecycle(ctx)?);
    findings.extend(lint_adr_author(ctx)?);
    findings.extend(lint_architecture_freshness(&ctx.doc)?);
    findings.extend(lint_status_freshness(&ctx.doc)?);
    findings.extend(lint_domain_freshness(&ctx.doc)?);
    findings.extend(lint_adapter_drift(ctx)?);
    findings.extend(lint_render_leak(ctx)?);
    findings.extend(lint_areas_repo_unregistered(ctx)?);
    findings.extend(lint_areas_duplicate_repo(ctx)?);
    findings.extend(lint_areas_merge_union(ctx)?);
    findings.extend(lint_delegate(ctx)?);
    findings.extend(lint_local_conf(ctx)?);
    findings.extend(lint_local_conf_keys(ctx)?);
    findings.extend(lint_local_conf_required(ctx)?);
    findings.extend(lint_local_conf_readable(ctx)?);
    findings.extend(lint_rounds(ctx)?);
    findings.extend(lint_clusters(ctx)?);
    findings.extend(lint_legacy_growth_sections(ctx)?);
    findings.extend(lint_codex_delegate_observations(ctx)?);
    findings.extend(lint_claim_identity(ctx)?);
    Ok(findings)
}

/// 남은 채택자 lint 훅 파일(`.project_manager/hooks/lint_*.py`, 이름 순서)마다 차단 finding 한 건. 실행하지 않는다.
pub fn removed_lint_hook_findings(home: &Home) -> Result<Vec<LintFinding>, EngineError> {
    let hooks = hooks_dir(home);
    if !is_dir(&hooks)? {
        return Ok(Vec::new());
    }
    Ok(sorted_glob(&hooks, HOOK_GLOB)?.iter().map(|path| lint_hook_removed_finding(&rel_to_repo(home, path))).collect())
}

/// `ConfRead` 를 처음 쓸 때 한 번 만든다.
pub(crate) fn conf_read<'c>(ctx: &'c LintCtx) -> Result<&'c ConfRead, EngineError> {
    cached(&ctx.conf, || ConfRead::load(ctx.home))
}
