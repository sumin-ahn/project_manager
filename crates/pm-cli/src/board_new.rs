//! 티켓 만들기 명령 — `new`·`promote`·`promote-scope` (Python `cli/board_ticket.py` 571~1,055행의 만들기 몫).
//!
//! `new` 는 접두·설계 값·제품 트리를 잠금 밖에서 확인하고, board 잠금 안에서 접두를 다시 확인한 뒤 ID 를 정하고 파일을 쓴다.
//! board git 이고 본문이 양식 그대로면 draft(`tickets/.drafts/`, board git 에 커밋하지 않음)로 쓴다. `promote` 는 대여 기록을 처음에
//! 한 번 읽고(손상은 쓰기 전에 엔진 오류) board 잠금 안에서 형식·사실 검사와 묶음 연결 확인을 모두 지난 뒤에만 파일을 옮긴다.
//! 제품 트리·기준 브랜치는 한 번만 구한다(Python 은 잠금 밖과 안에서 두 번, 다른 동작 14).

use crate::cli::{NewArgs, PromoteScopeArgs, ShowArgs};
use crate::task_args::{claim_code_tree, execution_actor, task_required};
use pm_core::body_lint::{format_issues, LintIssue};
use pm_core::cluster_rules::{new_cluster_fm, ticket_cluster, CLUSTER_ID_PREFIX};
use pm_core::design_rules::{resolve_design, validate_design};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::identity_args::Identity;
use pm_core::ticket_rules::{created_by_session, slugify, validate_prefix};
use pm_core::wiki_lint::{family_scope, valid_family_scope};
use pm_infra::areas_store::{id_prefix, registered_prefixes};
use pm_infra::board_dashboard::refresh_board;
use pm_infra::board_git;
use pm_infra::board_root_files::root_files_need_backfill;
use pm_infra::board_sync::sync_best_effort;
use pm_infra::body_lint::{body_lint_issues, FactSources, LintOptions};
use pm_infra::clock::today_local;
use pm_infra::cluster_binding::{cluster_binding_problem, cluster_complete_binding_problem, publish_overlap_material, slot_material_repo};
use pm_infra::ctx::Ctx;
use pm_infra::fs::{board_lock, is_absent, FsError};
use pm_infra::git::{cluster_current_branch, git_head_at, git_run};
use pm_infra::lease_store::{identity_tag, read_lease_rows_once, task_prefix, LeaseRows};
use pm_infra::paths::{decisions_dir, display, drafts_dir, rel_to_repo, resolve_lenient, specs_dir, template_file, tickets_dir};
use pm_infra::prefix_registry::{require_prefix_user_ack, revalidate_prefix_user_ack};
use pm_infra::stores::rounds_dir_for_ticket;
use pm_infra::ticket_store::{
    dump_cluster, dump_ticket, find_ticket_for_mutation, load_error, load_ticket, load_ticket_mapping, move_ticket, next_id,
    require_mapping, FindTicketError, LoadError,
};
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

/// promote 가 받는 출발 상태.
const PROMOTE_SOURCE_STATUSES: [&str; 2] = ["open", "draft"];
const DRAFT_STATUS: &str = "draft";
/// `binding_message` — 발행의 코드 트리·기준 브랜치를 읽지 못했을 때.
const BINDING_MESSAGE: &str = "[중단] 발행의 코드 트리와 기준 브랜치를 task 폴더에서 읽지 못했다 (`--task <task>`, task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가). 코드 없는 초안은 draft로 작성한 뒤 기존 cluster new로 연결하라.";
const MULTI_REPO_MESSAGE: &str = "multi-repo 네임스페이스 모드(등록 repo ≥2) — prefix 필요(미해소). `--prefix <PFX>` 로 명시하거나 task prefix 를 지정하라(`pm config task prefix <task> <PFX>`). 새 카테고리가 필요하면 1순위로 사용자에게 그 prefix 승인을 요청하라. 승인한 사용자만 부차적으로 `pm board init --prefix <PFX> --area <name> --user-ack <PFX>`를 대상값에 연결해 실행한다(세션 자동 부착 금지).";
/// 등록 접두가 이 수 이상이면 접두 없이 발행하지 않는다.
const MULTI_REPO_THRESHOLD: usize = 2;
/// 템플릿 본문의 자리 표시.
const TEMPLATE_ID_TOKEN: &str = "T-NNNN";
const TEMPLATE_TITLE_TOKEN: &str = "<제목>";

fn text(value: &str) -> Value {
    Value::Str(value.to_string())
}

/// 머리말 키 하나를 바꾸거나 끝에 더한다(Python `fm[key] = value`, 있던 키는 제자리).
fn set_key(fm: &mut Value, key: &str, value: Value) {
    let Value::Map(entries) = fm else { unreachable!("매핑 확인을 지난 머리말") };
    match entries.iter_mut().find(|(name, _)| matches!(name, Value::Str(k) if k == key)) {
        Some((_, slot)) => *slot = value,
        None => entries.push((text(key), value)),
    }
}

/// `x.split(",") if x else []`.
fn split_list(raw: Option<&str>) -> Value {
    Value::Seq(raw.filter(|raw| !raw.is_empty()).map(|raw| raw.split(',').map(text).collect()).unwrap_or_default())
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

/// 발행 접두 — 명시값, task 접두, 하나뿐인 등록 접두 순. 명시값은 형식을 먼저 본다.
struct PrefixChoice {
    prefix: Option<String>,
    surface: &'static str,
}

fn choose_prefix(ctx: &Ctx, args: &NewArgs, task: &str) -> Result<PrefixChoice, PmError> {
    let requested = args.prefix.as_deref().filter(|p| !p.is_empty());
    let surface = if requested.is_some() { "board new --prefix" } else { "board new derived prefix" };
    let explicit = match requested {
        Some(requested) => {
            if let Some(reason) = validate_prefix(requested) {
                return Err(PmError::Reject(format!("[중단] {reason}")));
            }
            Some(requested.to_string())
        }
        None => task_prefix(&ctx.home, task).map_err(EngineError::from)?,
    };
    let prefix = match explicit {
        Some(prefix) => Some(prefix),
        None => id_prefix(&ctx.home, None)?,
    };
    Ok(PrefixChoice { prefix, surface })
}

/// 잠금 안에서 만든 결과 — ID, 경로, 머리말, draft 인가, 새 묶음 기록 경로.
struct Created {
    tid: String,
    path: PathBuf,
    fm: Value,
    is_draft: bool,
    cluster_record: Option<PathBuf>,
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
    if registered_prefixes(&ctx.home)?.len() >= MULTI_REPO_THRESHOLD && prefix.is_none() {
        return Ok(reject_line(ctx, MULTI_REPO_MESSAGE));
    }
    let design = resolve_design(args.design.as_deref(), Some(&args.estimate));
    if let Some(reason) = validate_design(&design) {
        return Ok(reject_line(ctx, &format!("[중단] {reason}")));
    }
    let design_value = text(&design);
    let template = template_file(&ctx.home);
    let (tmpl_fm, tmpl_body) = load_ticket(&template).map_err(load_error)?;
    require_mapping(&ctx.home, &template, &tmpl_fm)?;
    let board_git_on = board_git::enabled(&ctx.home, ctx.env)?;
    let draft_lint_id = match tmpl_fm.get("id") {
        Some(value) if value.truthy() => py_str(value),
        _ => String::new(),
    };
    let draft_body = tmpl_body.replace(TEMPLATE_ID_TOKEN, &draft_lint_id).replace(TEMPLATE_TITLE_TOKEN, &args.title);
    let draft_first = board_git_on && !format_issues(&draft_lint_id, &draft_body, true, Some(&design_value)).is_empty();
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
    let locked = board_lock(&ctx.home, || {
        let mut prefix = prefix.clone();
        if let Some(requested) = &prefix {
            let expected = precheck.as_deref().expect("잠금 밖 판정이 있는 접두");
            prefix = Some(revalidate_prefix_user_ack(&ctx.home, ctx.out, requested, args.user_ack.as_deref(), expected, choice.surface)?);
        }
        let tid = next_id(&ctx.home, ctx.out, prefix.as_deref())?;
        let filename = format!("{tid}-{}.md", slugify(&args.title));
        let body = tmpl_body.replace(TEMPLATE_ID_TOKEN, &tid).replace(TEMPLATE_TITLE_TOKEN, &args.title);
        let is_draft = board_git_on && !format_issues(&tid, &body, true, Some(&design_value)).is_empty();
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
        set_key(&mut fm, "touches", split_list(args.touches.as_deref()));
        set_key(&mut fm, "depends_on", split_list(args.depends.as_deref()));
        set_key(&mut fm, "blocks", Value::Seq(Vec::new()));
        set_key(&mut fm, "tags", split_list(args.tag.as_deref()));
        set_key(&mut fm, "estimate", text(&args.estimate));
        set_key(&mut fm, "design", design_value.clone());
        set_key(&mut fm, "tier", text(&args.tier));
        // 판정이 잠금 안에서 처음 제품 연결을 요구하면 그때 구한다(보통은 잠금 밖에서 구한 값을 그대로 쓴다).
        let mut cluster_record = None;
        if !is_draft || positional {
            if basis.is_none() {
                let found = publish_base_branch(ctx, Some(&identity))?;
                if found.0.is_none() || found.1.as_deref().is_none_or(str::is_empty) {
                    ctx.out.err_line(BINDING_MESSAGE);
                    return Ok(None);
                }
                basis = Some(found);
            }
        }
        if !is_draft {
            let base_branch = basis.as_ref().and_then(|(_, base)| base.as_deref());
            let cluster_fm = new_cluster_fm(&format!("{CLUSTER_ID_PREFIX}{tid}"), std::slice::from_ref(&tid), base_branch, None, None);
            let cluster = cluster_fm.get("id").map(py_str).expect("새 묶음 기록은 id 를 가진다");
            cluster_record = Some(dump_cluster(&ctx.home, &cluster_fm).map_err(fs_error)?);
            set_key(&mut fm, "cluster", text(&cluster));
        }
        let path = if is_draft { drafts_dir(&ctx.home).join(&filename) } else { tickets_dir(&ctx.home).join("open").join(&filename) };
        dump_ticket(&path, &fm, &body).map_err(fs_error)?;
        Ok(Some(Created { tid, path, fm, is_draft, cluster_record }))
    })?;
    let Some(created) = locked else { return Ok(Exit::Rejected) };
    publish_new(ctx, &identity, &leases, created)
}

/// `new` 의 잠금 밖 마무리 — 출력, 대시보드, 동기, 발행 재료.
fn publish_new(ctx: &Ctx, identity: &Identity, leases: &LeaseRows, created: Created) -> Result<Exit, PmError> {
    let Created { tid, path, fm, is_draft, cluster_record } = created;
    ctx.out.line(&format!("created {tid} ({})", rel_to_repo(&ctx.home, &path)));
    ctx.out.line("  → fill in 목표 / 완료 조건 / 참고, then `pm board lint --blocking` (placeholders left in the body fail lint)");
    if cluster_record.is_some() {
        let cluster = fm.get("cluster").map(py_str).unwrap_or_default();
        ctx.out.err_line(&format!("  ⓘ 크기 1 묶음 기록 생성: {cluster}"));
    }
    if is_draft {
        ctx.out.err_line(&format!(
            "  ⚠ draft — board-git 미커밋(공유 board 오염 방지): 미충전(placeholder/thin) 본문. 본문을 채운 뒤 `pm board promote {tid}` 로 승격(open/ 이동 + board-git 커밋)하라."
        ));
    } else {
        refresh_board(&ctx.home, ctx.clock, ctx.out)?;
    }
    let sync_needed = !is_draft || root_files_need_backfill(&ctx.home)?;
    let mut ready = true;
    if sync_needed {
        let label = if is_draft { format!("new {tid} draft isolation") } else { format!("new {tid}") };
        let mut paths = vec![path.clone()];
        paths.extend(cluster_record);
        ready = sync_best_effort(ctx.git, &ctx.home, ctx.env, ctx.out, &label, &paths)?;
    }
    if !ready {
        let label = if is_draft { "draft 격리 기록" } else { "기록" };
        ctx.out.err_line(&format!("  ⚠ board-git {label} 보류: local-only/uncommitted"));
    }
    let repo = slot_material_repo(&ctx.home, leases, identity.repo.as_deref(), identity.task.as_deref())?;
    for line in publish_overlap_material(&ctx.home, ctx.out, leases, &tid, fm.get("touches"), repo.as_deref())? {
        ctx.out.err_line(&line);
    }
    Ok(Exit::Success)
}

fn reject_line(ctx: &Ctx, line: &str) -> Exit {
    ctx.out.err_line(line);
    Exit::Rejected
}

// ── promote ─────────────────────────────────────────────────────────────

/// 잠금 안 promote 의 결과 — 거절 종료이거나 (동기 경로, 옮겼는가, 머리말).
enum PromoteStep {
    Stop(Exit),
    Go { touched: Vec<PathBuf>, moved: bool, fm: Value },
}

/// 형식·사실 검사 — 경고 종류는 먼저 쓰고, 나머지가 있으면 거절 글.
fn promote_lint(ctx: &Ctx, leases: &LeaseRows, id: &str, fm: &Value, body: &str) -> Result<Option<Exit>, PmError> {
    let sources = FactSources { git: ctx.git, home: &ctx.home, leases, out: ctx.out };
    let options = LintOptions { strict_sections: true, design: fm.get("design"), touches: fm.get("touches"), content_facts: true };
    let issues = body_lint_issues(&sources, id, body, &options)?;
    let (advisories, remaining): (Vec<LintIssue>, Vec<LintIssue>) = issues.into_iter().partition(LintIssue::is_promote_advisory);
    for issue in &advisories {
        ctx.out.err_line(&format!("  ⚠ [{}] {}", issue.kind, issue.detail));
    }
    if remaining.is_empty() {
        return Ok(None);
    }
    ctx.out.err_line(&format!("promote 거부 — {id} 에 아직 미충전 {}건:", remaining.len()));
    for issue in &remaining {
        ctx.out.err_line(&format!("  ✗ [{}] {}", issue.kind, issue.detail));
    }
    Ok(Some(Exit::Rejected))
}

/// `cmd_promote`.
pub(crate) fn cmd_promote(ctx: &Ctx, args: &ShowArgs) -> Result<Exit, PmError> {
    let id = args.id.as_str();
    // 대여 기록은 처음에 한 번 엄격히 읽는다(손상은 파일을 옮기기 전에 엔진 오류, 다른 동작 5·6).
    let leases = read_lease_rows_once(&ctx.home).map_err(EngineError::from)?;
    let board_git_on = board_git::enabled(&ctx.home, ctx.env)?;
    let step = board_lock(&ctx.home, || {
        let (status, path) = match find_ticket_for_mutation(&ctx.home, id) {
            Ok(found) => found,
            Err(FindTicketError::NotFound(message)) => {
                ctx.out.err_line(&message);
                return Ok(PromoteStep::Stop(Exit::UsageError));
            }
            Err(FindTicketError::Engine(error)) => return Err(error.into()),
        };
        if !PROMOTE_SOURCE_STATUSES.contains(&status.as_str()) {
            return Ok(PromoteStep::Stop(reject_line(
                ctx,
                &format!("cannot promote {id}: currently in {status}/ (promote 는 open/draft 만)"),
            )));
        }
        let (mut fm, body) = load_ticket_mapping(&ctx.home, &path)?;
        if board_git_on {
            if let Some(exit) = promote_lint(ctx, &leases, id, &fm, &body)? {
                return Ok(PromoteStep::Stop(exit));
            }
            let cluster = ticket_cluster(id, Some(&fm))?;
            let mut problem = cluster_binding_problem(ctx.git, &ctx.home, ctx.out, &leases, &cluster, None)?;
            if problem.is_none() {
                let declared = match fm.get("cluster") {
                    Some(value) if value.truthy() => py_str(value),
                    _ => String::new(),
                };
                problem = cluster_complete_binding_problem(&ctx.home, ctx.out, id, &fm, Some(&declared))?;
            }
            if let Some(problem) = problem {
                return Ok(PromoteStep::Stop(reject_line(ctx, &format!("[중단] promote 연결 검증: {problem}"))));
            }
        }
        let mut touched = vec![path.clone()];
        let mut moved = false;
        if status == DRAFT_STATUS {
            set_key(&mut fm, "status", text("open"));
            dump_ticket(&path, &fm, &body).map_err(fs_error)?;
            touched.push(move_ticket(&ctx.home, &path, "open").map_err(fs_error)?);
            moved = true;
        }
        let round_dir = rounds_dir_for_ticket(id, &tickets_dir(&ctx.home)).map_err(|e| EngineError::new("RoundsError", e.0))?;
        if pm_infra::fs::is_dir(&round_dir).map_err(EngineError::from)? {
            touched.push(round_dir);
        }
        Ok(PromoteStep::Go { touched, moved, fm })
    })?;
    let (touched, moved, fm) = match step {
        PromoteStep::Stop(exit) => return Ok(exit),
        PromoteStep::Go { touched, moved, fm } => (touched, moved, fm),
    };
    if moved {
        refresh_board(&ctx.home, ctx.clock, ctx.out)?;
    }
    let ready = sync_best_effort(ctx.git, &ctx.home, ctx.env, ctx.out, &format!("promote {id}"), &touched)?;
    if !board_git_on {
        let placement = if moved { "draft → open/" } else { "open/ 그대로" };
        ctx.out.line(&format!("promoted {id} ({placement} · board 가 홈 git 안이라 커밋 없음)"));
    } else if ready {
        ctx.out.line(&format!("promoted {id} (board-git 승격 완료)"));
    } else {
        ctx.out.line(&format!("promoted {id} (board-git 기록 보류: local-only/uncommitted)"));
    }
    let session = match fm.get("created_by") {
        Some(Value::Null) | None => None,
        Some(value) => created_by_session(&py_str(value)),
    };
    let repo = slot_material_repo(&ctx.home, &leases, None, session.as_deref())?;
    for line in publish_overlap_material(&ctx.home, ctx.out, &leases, id, fm.get("touches"), repo.as_deref())? {
        ctx.out.err_line(&line);
    }
    Ok(Exit::Success)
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

/// `cmd_promote_scope` — `decisions/`·`specs/` 문서의 머리말 `family_scope` 를 바꾼다(잠금 없음, Python 과 같다).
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
    if !exists(&path)? {
        ctx.out.err_line(&format!("file not found: {shown}"));
        return Ok(Exit::UsageError);
    }
    // Python 은 `ValueError`(머리말 문법, UTF-8 아님)를 거절로 바꾼다. YAML 문법 오류도 같은 거절로 낸다(다른 동작 11).
    let (mut fm, body) = match load_ticket(&path) {
        Ok(loaded) => loaded,
        Err(error @ (LoadError::Parse(_) | LoadError::Read(FsError::Decode(_)))) => {
            return Ok(reject_line(ctx, &format!("cannot retag {shown}: {error}")));
        }
        Err(error) => return Err(load_error(error).into()),
    };
    if !matches!(fm, Value::Map(_)) {
        return Err(EngineError::new("형식 오류", format!("머리말이 매핑이 아니다 ({})", fm.type_name())).into());
    }
    let old_scope = family_scope(&fm);
    if old_scope == new_scope && matches!(fm.get("family_scope"), Some(Value::Str(_))) {
        ctx.out.line(&format!("family_scope already {} — no change ({shown})", py_repr_str(&new_scope)));
        return Ok(Exit::Success);
    }
    set_key(&mut fm, "family_scope", text(&new_scope));
    dump_ticket(&path, &fm, &body).map_err(fs_error)?;
    ctx.out.line(&format!("promoted scope {} → {} ({shown})", py_repr_str(&old_scope), py_repr_str(&new_scope)));
    Ok(Exit::Success)
}
