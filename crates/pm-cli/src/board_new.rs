//! 티켓 만들기 명령 — `new`·`promote`·`promote-scope` (Python `cli/board_ticket.py` 571~1,055행의 만들기 몫).
//!
//! `new` 는 접두·설계 값·제품 트리를 먼저 확인하고, 올리는 plan 안에서 접두를 다시 확인한 뒤 ID 를 정한다. 본문에 빈 절이 있으면
//! `draft` 로 만든다. `promote` 는 대여 기록을 처음에 한 번 읽고(손상은 쓰기 전에 엔진 오류) plan 안에서 형식·사실 검사와 묶음 연결
//! 확인을 모두 지난 뒤에만 파일을 옮긴다.
//! 제품 트리·기준 브랜치는 한 번만 구한다(Python 은 잠금 밖과 안에서 두 번, 다른 동작 14).

use crate::cli::{NewArgs, PromoteArgs, PromoteScopeArgs};
use crate::record::record;
use crate::task_args::{claim_code_tree, execution_actor, task_required};
use pm_core::body_lint::{format_issues, LintIssue};
use pm_core::cluster_rules::{new_cluster_fm, ticket_cluster, CLUSTER_ID_PREFIX};
use pm_core::design_rules::{resolve_design, validate_design};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::fix_rules::words;
use pm_core::identity_args::Identity;
use pm_core::prefix_rules::{parse_prefix_arg, NO_PREFIX_LABEL};
use pm_core::ticket_rules::{created_by_session, fold_key, slugify, validate_prefix};
use pm_core::wiki_lint::{family_scope, valid_family_scope};
use pm_infra::areas_store::{id_prefix, registered_prefixes};
use pm_infra::body_lint::{body_lint_issues, FactSources, LintOptions};
use pm_infra::clock::today_local;
use pm_infra::cluster_binding::{cluster_binding_problem, cluster_complete_binding_problem, publish_overlap_material, slot_material_repo};
use pm_infra::ctx::Ctx;
use pm_infra::fs::{is_absent, FsError};
use pm_infra::git::{cluster_current_branch, git_head_at, git_run};
use pm_infra::lease_store::{identity_tag, read_lease_rows_once, task_prefix, LeaseRows};
use pm_infra::paths::{decisions_dir, display, rel_to_repo, resolve_lenient, specs_dir, template_file, tickets_dir};
use pm_infra::prefix_registry::{moved_prefix, require_prefix_user_ack, revalidate_prefix_user_ack, scan_prefix_tickets};
use pm_infra::stores::rounds_dir;
use pm_infra::ticket_fix::depend_problem;
use pm_infra::record_push::{changed_paths, push_record_saying, Edits, Place, Planned};
use pm_infra::ticket_store::{
    find_ticket_for_mutation, load_error, load_ticket, move_ticket_edit, next_id, read_ticket, require_mapping, set_key, ticket_document, write_cluster,
    write_ticket, FindTicketError, LoadError,
};
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

/// promote 가 받는 출발 상태.
const PROMOTE_SOURCE_STATUSES: [&str; 2] = ["open", "draft"];
const DRAFT_STATUS: &str = "draft";
/// `binding_message` — 발행의 코드 트리·기준 브랜치를 읽지 못했을 때.
const BINDING_MESSAGE: &str = "[중단] 발행의 코드 트리와 기준 브랜치를 task 폴더에서 읽지 못했다 (`--task <task>`, task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가). 코드 없는 초안은 draft로 작성한 뒤 기존 cluster new로 연결하라.";
/// 템플릿 본문의 자리 표시.
const TEMPLATE_ID_TOKEN: &str = "T-NNNN";
const TEMPLATE_TITLE_TOKEN: &str = "<제목>";

fn text(value: &str) -> Value {
    Value::Str(value.to_string())
}

/// 쉼표로 나눈 값의 목록 칸.
fn list_value(raw: Option<&str>) -> Value {
    Value::Seq(words(raw.unwrap_or_default()).iter().map(|word| text(word)).collect())
}

fn fs_error(error: FsError) -> PmError {
    EngineError::from(error).into()
}

/// 링크를 따라가는 있음 확인 — 없음은 `NotFound`·`NotADirectory` 뿐.
fn exists(path: &Path) -> Result<bool, PmError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(fs_error(FsError::Io { error, path: Some(display(path)), path2: None })),
    }
}

// ── new ─────────────────────────────────────────────────────────────────

/// `_cluster_publish_base_branch` — 묶음 기록에 적을 `(코드 트리, 기준 브랜치)`. 트리를 못 정하거나 git 최상위가 아니면 둘 다 None.
pub(crate) fn publish_base_branch(ctx: &Ctx, identity: Option<&Identity>) -> Result<(Option<PathBuf>, Option<String>), PmError> {
    let Some(tree) = claim_code_tree(ctx, identity)? else { return Ok((None, None)) };
    if !exists(&tree.join(".git"))? || git_head_at(ctx.git, &tree).map_err(EngineError::from)?.is_empty() {
        return Ok((None, None));
    }
    let top = match git_run(ctx.git, &tree, &["rev-parse", "--show-toplevel"]).map_err(EngineError::from)? {
        Some((0, stdout)) => PathBuf::from(py_strip(&stdout)),
        _ => return Ok((None, None)),
    };
    if !top.is_absolute() || resolve_lenient(&top)? != resolve_lenient(&tree)? {
        return Ok((None, None));
    }
    let branch = cluster_current_branch(ctx.git, &tree).map_err(EngineError::from)?;
    Ok((Some(tree), branch))
}

/// 새 티켓의 프리픽스. 명시값(`none` 이면 없음), task 의 것, 등록부에 하나뿐인 것, 없음의 차례다. 명시값은 꼴을 먼저 본다.
struct PrefixChoice {
    prefix: Option<String>,
    /// 명시값도 task 의 프리픽스도 없어 등록부에서 정했는가.
    from_registry: bool,
    surface: &'static str,
}

fn choose_prefix(ctx: &Ctx, args: &NewArgs, task: &str) -> Result<PrefixChoice, PmError> {
    let requested = args.prefix.as_deref().filter(|p| !p.is_empty());
    let surface = if requested.is_some() { "board new --prefix" } else { "board new derived prefix" };
    let explicit = match requested {
        Some(requested) if parse_prefix_arg(requested).is_none() => return Ok(PrefixChoice { prefix: None, from_registry: false, surface }),
        Some(requested) => {
            if let Some(reason) = validate_prefix(requested) {
                return Err(PmError::Reject(format!("[중단] {reason}")));
            }
            Some(requested.to_string())
        }
        None => {
            let prefix = task_prefix(&ctx.home, task).map_err(EngineError::from)?;
            if let Some(prefix) = &prefix {
                refuse_moved_prefix(ctx, prefix)?;
            }
            prefix
        }
    };
    let from_registry = explicit.is_none();
    let prefix = match explicit {
        Some(prefix) => Some(prefix),
        None => id_prefix(&ctx.home, None)?,
    };
    Ok(PrefixChoice { prefix, from_registry, surface })
}

/// task 의 프리픽스가 지난 번호에만 남았으면 멈춘다. 그대로 만들면 다른 PC 가 바꾼 프리픽스를 되살린다. 등록부에 있으면 티켓만 모두 뗀 것이다.
fn refuse_moved_prefix(ctx: &Ctx, prefix: &str) -> Result<(), PmError> {
    if registered_prefixes(&ctx.home)?.iter().any(|known| fold_key(Some(known)) == fold_key(Some(prefix))) {
        return Ok(());
    }
    let (tickets, _) = scan_prefix_tickets(&ctx.home, ctx.out)?;
    let Some(now) = moved_prefix(&tickets, prefix) else { return Ok(()) };
    let said = now.as_ref().map_or("떼어졌다".to_string(), |now| format!("{now} 로 바뀌었다"));
    Err(PmError::Reject(format!(
        "멈춤: 프리픽스 {prefix} 는 {said}. 이 PC 를 맞춘다: `pm board prefix rename {prefix} {}`\n사용자가 {prefix} 로 계속 만들라고 하면 `--prefix {prefix} --user-ack {prefix}` 를 붙인다\n만든 것은 없다",
        now.as_deref().unwrap_or(NO_PREFIX_LABEL)
    )))
}

/// 만든 티켓. ID, 경로, 머리말, draft 인가.
struct Created {
    tid: String,
    path: PathBuf,
    fm: Value,
    is_draft: bool,
}

/// `cmd_new`.
pub(crate) fn cmd_new(ctx: &Ctx, args: &NewArgs) -> Result<Exit, PmError> {
    let Some(identity) = execution_actor(ctx, args.repo.as_deref(), args.slot, args.task.as_deref())? else {
        return Err(PmError::Reject(task_required("new", "pm board new \"<제목>\"")));
    };
    let task = identity.task.clone().expect("실행 정체성은 task 를 가진다");
    // 대여 기록은 처음에 한 번 엄격히 읽는다(손상은 쓰기 전에 엔진 오류, 다른 동작 4).
    let leases = read_lease_rows_once(&ctx.home).map_err(EngineError::from)?;
    let choice = choose_prefix(ctx, args, &task)?;
    let mut prefix = choice.prefix.clone();
    if let Some(requested) = &choice.prefix {
        prefix = Some(require_prefix_user_ack(&ctx.home, ctx.out, requested, args.user_ack.as_deref(), choice.surface)?);
    }
    let precheck = prefix.clone();
    let registered = registered_prefixes(&ctx.home)?;
    let design = resolve_design(args.design.as_deref(), Some(&args.estimate));
    if let Some(reason) = validate_design(&design) {
        return Ok(reject_line(ctx, &format!("[중단] {reason}")));
    }
    let design_value = text(&design);
    let template = template_file(&ctx.home);
    let (tmpl_fm, tmpl_body) = load_ticket(&template).map_err(load_error)?;
    require_mapping(&ctx.home, &template, &tmpl_fm)?;
    let draft_lint_id = match tmpl_fm.get("id") {
        Some(value) if value.truthy() => py_str(value),
        _ => String::new(),
    };
    let draft_body = tmpl_body.replace(TEMPLATE_ID_TOKEN, &draft_lint_id).replace(TEMPLATE_TITLE_TOKEN, &args.title);
    let touches = list_value(args.touches.as_deref());
    let draft_first = !format_issues(&draft_lint_id, &draft_body, true, Some(&touches)).is_empty();
    // Python `args.repo or args.slot` — 빈 `--repo`·`--slot 0` 은 위치 인자가 아니다. 잠금 안 판정도 이 값을 쓴다.
    let positional = args.repo.as_deref().is_some_and(|repo| !repo.is_empty()) || args.slot.is_some_and(|slot| slot != 0);
    let mut basis: Option<(Option<PathBuf>, Option<String>)> = None;
    if !draft_first || positional {
        let found = publish_base_branch(ctx, Some(&identity))?;
        if found.0.is_none() || found.1.as_deref().is_none_or(str::is_empty) {
            return Ok(reject_line(ctx, BINDING_MESSAGE));
        }
        basis = Some(found);
    }
    let recorded = push_record_saying(ctx, Place::Board, &mut |ctx, edits| {
        let mut prefix = prefix.clone();
        // 명시한 것도 task 의 것도 없으면 등록부에서 프리픽스를 정했다. 원격을 받아 다시 짤 때 등록부가 달라졌으면 처음부터 다시 정한다.
        if choice.from_registry && registered_prefixes(&ctx.home)? != registered {
            return Ok(Planned::Stop(reject_line(ctx, "[중단] 그 사이 다른 PC 가 등록부의 프리픽스를 바꿨다. 만든 것은 없다. 같은 명령을 다시 부른다")));
        }
        if let Some(requested) = &prefix {
            let expected = precheck.as_deref().expect("잠금 밖 판정이 있는 접두");
            prefix = Some(revalidate_prefix_user_ack(&ctx.home, ctx.out, requested, args.user_ack.as_deref(), expected, choice.surface)?);
        }
        let mut problems = Vec::new();
        for dep in words(args.depends.as_deref().unwrap_or_default()) {
            problems.extend(depend_problem(ctx, None, &dep)?);
        }
        if !problems.is_empty() {
            return Ok(Planned::Stop(reject_line(ctx, &format!("멈춤: {}\n만든 것은 없다", problems.join("\n")))));
        }
        let tid = next_id(&ctx.home, ctx.out, prefix.as_deref())?;
        let filename = format!("{tid}-{}.md", slugify(&args.title));
        let body = tmpl_body.replace(TEMPLATE_ID_TOKEN, &tid).replace(TEMPLATE_TITLE_TOKEN, &args.title);
        let is_draft = !format_issues(&tid, &body, true, Some(&touches)).is_empty();
        let mut fm = tmpl_fm.clone();
        set_key(&mut fm, "id", text(&tid));
        set_key(&mut fm, "title", text(&args.title));
        set_key(&mut fm, "status", text(if is_draft { DRAFT_STATUS } else { "open" }));
        set_key(&mut fm, "created", text(&today_local(ctx.clock)?));
        let created_by = identity_tag(&ctx.home, ctx.env, ctx.git, Some(&task), args.user.as_deref())?;
        set_key(&mut fm, "created_by", created_by.as_deref().map_or(Value::Null, text));
        for key in ["claimed_by", "claimed_at", "completed_at"] {
            set_key(&mut fm, key, Value::Null);
        }
        set_key(&mut fm, "touches", touches.clone());
        set_key(&mut fm, "depends_on", list_value(args.depends.as_deref()));
        set_key(&mut fm, "tags", list_value(args.tag.as_deref()));
        set_key(&mut fm, "estimate", text(&args.estimate));
        set_key(&mut fm, "design", design_value.clone());
        set_key(&mut fm, "tier", text(&args.tier));
        // 판정이 잠금 안에서 처음 제품 연결을 요구하면 그때 구한다(보통은 잠금 밖에서 구한 값을 그대로 쓴다).
        if !is_draft || positional {
            if basis.is_none() {
                let found = publish_base_branch(ctx, Some(&identity))?;
                if found.0.is_none() || found.1.as_deref().is_none_or(str::is_empty) {
                    return Ok(Planned::Stop(reject_line(ctx, BINDING_MESSAGE)));
                }
                basis = Some(found);
            }
        }
        if !is_draft {
            let base_branch = basis.as_ref().and_then(|(_, base)| base.as_deref());
            let cluster_fm = new_cluster_fm(&format!("{CLUSTER_ID_PREFIX}{tid}"), std::slice::from_ref(&tid), base_branch, None, None);
            let cluster = cluster_fm.get("id").map(py_str).expect("새 묶음 기록은 id 를 가진다");
            write_cluster(edits, &ctx.home, &cluster_fm)?;
            set_key(&mut fm, "cluster", text(&cluster));
        }
        let path = tickets_dir(&ctx.home).join(if is_draft { DRAFT_STATUS } else { "open" }).join(&filename);
        write_ticket(edits, &path, &fm, &body)?;
        Ok(Planned::Go { message: format!("new {tid}"), done: Created { tid, path, fm, is_draft } })
    })?;
    let Created { tid, fm, is_draft, .. } = match recorded {
        Ok(recorded) => {
            ctx.out.line(&format!("created {} ({}){}", recorded.done.tid, rel_to_repo(&ctx.home, &recorded.done.path), recorded.note));
            recorded.done
        }
        Err(exit) => return Ok(exit),
    };
    if is_draft {
        ctx.out.line(&format!("  → 본문의 빈 절을 채운 뒤 `pm board promote {tid}`"));
    } else {
        ctx.out.err_line(&format!("  ⓘ 크기 1 묶음 기록 생성: {}", fm.get("cluster").map(py_str).unwrap_or_default()));
    }
    ctx.out.line(&format!("  프리픽스를 바꾸거나 떼려면 `pm board prefix set <프리픽스|none> {tid}`, 번호를 고르려면 `pm board reid {tid}=<새 번호>`"));
    let repo = slot_material_repo(&ctx.home, &leases, identity.repo.as_deref(), identity.task.as_deref())?;
    for line in publish_overlap_material(&ctx.home, ctx.out, &leases, &tid, fm.get("touches"), repo.as_deref())? {
        ctx.out.err_line(&line);
    }
    Ok(Exit::Success)
}

fn reject_line(ctx: &Ctx, line: &str) -> Exit {
    ctx.out.err_line(line);
    Exit::Rejected
}

// ── promote ─────────────────────────────────────────────────────────────

/// 승격을 막는 것.
#[derive(Default)]
pub(crate) struct PromoteProblems {
    /// 막지 않는 것.
    pub advisories: Vec<LintIssue>,
    /// 본문에서 채우지 않은 것과 틀린 것.
    pub unfilled: Vec<LintIssue>,
    /// 묶음 기록과 어긋난 것.
    pub binding: Option<String>,
}

/// 승격을 막는 것을 모은다. 본문이 걸리면 묶음은 보지 않는다. `pm session assign` 도 쓴다.
pub(crate) fn promote_problems(ctx: &Ctx, leases: &LeaseRows, id: &str, fm: &Value, body: &str) -> Result<PromoteProblems, PmError> {
    let sources = FactSources { git: ctx.git, home: &ctx.home, leases, out: ctx.out };
    let options = LintOptions { strict_sections: true, touches: fm.get("touches"), content_facts: true };
    let (advisories, unfilled): (Vec<LintIssue>, Vec<LintIssue>) = body_lint_issues(&sources, id, body, &options)?.into_iter().partition(LintIssue::is_promote_advisory);
    if !unfilled.is_empty() {
        return Ok(PromoteProblems { advisories, unfilled, binding: None });
    }
    let cluster = ticket_cluster(id, Some(fm))?;
    let mut binding = cluster_binding_problem(ctx.git, &ctx.home, ctx.out, leases, &cluster, None)?;
    if binding.is_none() {
        let declared = match fm.get("cluster") {
            Some(value) if value.truthy() => py_str(value),
            _ => String::new(),
        };
        binding = cluster_complete_binding_problem(&ctx.home, ctx.out, id, fm, Some(&declared))?;
    }
    Ok(PromoteProblems { advisories, unfilled, binding })
}

/// 초안 `path` 를 열린 티켓으로 옮긴다. 손으로 채운 라운드(`section-add`)도 함께 올린다. 새 경로다.
pub(crate) fn promote_edit(ctx: &Ctx, edits: &mut Edits, id: &str, path: &Path) -> Result<PathBuf, PmError> {
    let (mut fm, body) = read_ticket(edits, &ctx.home, path)?;
    set_key(&mut fm, "status", text("open"));
    let to = move_ticket_edit(edits, path, "open", &fm, &body)?;
    for round in changed_paths(ctx, Place::Board, Some(&[rounds_dir(&tickets_dir(&ctx.home)).join(id)]))? {
        edits.include(&round)?;
    }
    Ok(to)
}

/// `cmd_promote`.
pub(crate) fn cmd_promote(ctx: &Ctx, args: &PromoteArgs) -> Result<Exit, PmError> {
    let id = args.id.as_str();
    // 대여 기록은 처음에 한 번 엄격히 읽는다(손상은 파일을 옮기기 전에 엔진 오류, 다른 동작 5·6).
    let leases = read_lease_rows_once(&ctx.home).map_err(EngineError::from)?;
    let mut published = Value::Null;
    let exit = record(ctx, Place::Board, &mut |ctx, edits| promote_plan(ctx, edits, &leases, id, &mut published))?;
    if exit != Exit::Success {
        return Ok(exit);
    }
    let session = match published.get("created_by") {
        Some(Value::Null) | None => None,
        Some(value) => created_by_session(&py_str(value)),
    };
    let repo = slot_material_repo(&ctx.home, &leases, None, session.as_deref())?;
    for line in publish_overlap_material(&ctx.home, ctx.out, &leases, id, published.get("touches"), repo.as_deref())? {
        ctx.out.err_line(&line);
    }
    Ok(Exit::Success)
}

/// 승격의 확인과 이동. 올린 머리말을 `published` 에 준다.
fn promote_plan(ctx: &Ctx, edits: &mut Edits, leases: &LeaseRows, id: &str, published: &mut Value) -> Result<Planned<String>, PmError> {
    let (status, path) = match find_ticket_for_mutation(&ctx.home, id) {
        Ok(found) => found,
        Err(FindTicketError::NotFound(message)) => {
            ctx.out.err_line(&message);
            return Ok(Planned::Stop(Exit::UsageError));
        }
        Err(FindTicketError::Duplicate(message)) => return Ok(Planned::Stop(reject_line(ctx, &message))),
        Err(FindTicketError::Engine(error)) => return Err(error.into()),
    };
    if !PROMOTE_SOURCE_STATUSES.contains(&status.as_str()) {
        let line = format!("cannot promote {id}: currently in {status}/ (promote 는 open/draft 만)");
        return Ok(Planned::Stop(reject_line(ctx, &line)));
    }
    let (mut fm, body) = read_ticket(edits, &ctx.home, &path)?;
    let problems = promote_problems(ctx, leases, id, &fm, &body)?;
    for issue in &problems.advisories {
        ctx.out.err_line(&format!("  ⚠ [{}] {}", issue.kind, issue.detail));
    }
    if !problems.unfilled.is_empty() {
        ctx.out.err_line(&format!("promote 거부 — {id} 에 아직 미충전 {}건:", problems.unfilled.len()));
        for issue in &problems.unfilled {
            ctx.out.err_line(&format!("  ✗ [{}] {}", issue.kind, issue.detail));
        }
        return Ok(Planned::Stop(Exit::Rejected));
    }
    if let Some(problem) = problems.binding {
        return Ok(Planned::Stop(reject_line(ctx, &format!("[중단] promote 연결 검증: {problem}"))));
    }
    if status == DRAFT_STATUS {
        promote_edit(ctx, edits, id, &path)?;
        set_key(&mut fm, "status", text("open"));
    } else {
        edits.include(&path)?;
    }
    *published = fm;
    Ok(Planned::Go { message: format!("promote {id}"), done: format!("promoted {id}") })
}

// ── promote-scope ───────────────────────────────────────────────────────

/// `_in_scope_aware_dir` — 경로가 `decisions/`·`specs/` 안(또는 그 폴더 자신)인가.
fn in_scope_aware_dir(ctx: &Ctx, resolved: &Path) -> Result<bool, PmError> {
    for base in [decisions_dir(&ctx.home), specs_dir(&ctx.home)] {
        let base = resolve_lenient(&base)?;
        if resolved == base || resolved.starts_with(&base) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `cmd_promote_scope` — `decisions/`·`specs/` 문서의 머리말 `family_scope` 를 바꿔 올린다.
pub(crate) fn cmd_promote_scope(ctx: &Ctx, args: &PromoteScopeArgs) -> Result<Exit, PmError> {
    let new_scope = py_strip(&args.to).to_string();
    if !valid_family_scope(&new_scope) {
        return Ok(reject_line(
            ctx,
            &format!("invalid --to scope {}: `shared` 또는 repo prefix (영숫자·-·_) 여야 함.", py_repr_str(&new_scope)),
        ));
    }
    let target = Path::new(&args.file);
    let joined = if target.is_absolute() { target.to_path_buf() } else { ctx.home.root.join(target) };
    // Windows 의 드라이브 상대 경로(`C:foo`)는 붙여도 절대 경로가 아니다 — Python `resolve()` 처럼 그 드라이브의 현재 폴더로 푼다.
    let joined = std::path::absolute(&joined).map_err(|error| fs_error(FsError::Io { error, path: Some(display(&joined)), path2: None }))?;
    let path = resolve_lenient(&joined)?;
    let shown = rel_to_repo(&ctx.home, &path);
    if !in_scope_aware_dir(ctx, &path)? {
        return Ok(reject_line(
            ctx,
            &format!("refusing to retag {shown}: scope 승격은 decisions/·specs/ 문서만 대상 (ADR/spec scope 승격 명령)."),
        ));
    }
    record(ctx, Place::Home, &mut |ctx, edits| scope_plan(ctx, edits, &path, &shown, &new_scope))
}

fn scope_plan(ctx: &Ctx, edits: &mut Edits, path: &Path, shown: &str, new_scope: &str) -> Result<Planned<String>, PmError> {
    // Python 은 `ValueError`(머리말 문법, UTF-8 아님)를 거절로 바꾼다. YAML 문법 오류도 같은 거절로 낸다(다른 동작 11).
    // 바탕을 먼저 기억한다. 아래 읽기 뒤에 저장된 글도 합쳐진다.
    if edits.read(path)?.is_none() {
        ctx.out.err_line(&format!("file not found: {shown}"));
        return Ok(Planned::Stop(Exit::UsageError));
    }
    let (mut fm, body) = match load_ticket(path) {
        Ok(loaded) => loaded,
        Err(error @ (LoadError::Parse(_) | LoadError::Read(FsError::Decode(_)))) => {
            return Ok(Planned::Stop(reject_line(ctx, &format!("cannot retag {shown}: {error}"))));
        }
        Err(error) => return Err(load_error(error).into()),
    };
    if !matches!(fm, Value::Map(_)) {
        return Err(EngineError::new("형식 오류", format!("머리말이 매핑이 아니다 ({})", fm.type_name())).into());
    }
    let old_scope = family_scope(&fm);
    let done = if old_scope == new_scope && matches!(fm.get("family_scope"), Some(Value::Str(_))) {
        format!("family_scope already {} — no change ({shown})", py_repr_str(new_scope))
    } else {
        set_key(&mut fm, "family_scope", text(new_scope));
        edits.write_text(path, &ticket_document(&fm, &body, "\n"))?;
        format!("promoted scope {} → {} ({shown})", py_repr_str(&old_scope), py_repr_str(new_scope))
    };
    Ok(Planned::Go { message: format!("promote-scope {shown} {new_scope}"), done })
}
