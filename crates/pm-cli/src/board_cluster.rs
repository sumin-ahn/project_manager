//! `cluster new` / `cluster show` (Python `cli/board_cluster.py`).
//!
//! `cluster new` 의 거절은 모두 첫 쓰기 앞이다. 통합 브랜치를 만들 수 없으면(기준 브랜치를 정하지 못함, `git branch` 실패) 묶음
//! 기록을 쓰기 전에 거절한다(Python 은 기록을 쓰고 rc 0, 다른 동작 D1). 기록을 올리지 못하면 방금 만든 브랜치도 지운다. `cluster show` 의 `budget` 이 매핑이 아니면 묶음 기록 형식 오류다(D11).

use crate::board::read_home;
use crate::board_new::publish_base_branch;
use crate::cli::{ClusterCommand, ClusterNewArgs};
use crate::session_cmd::stop;
use crate::task_args::{claim_code_tree, execution_actor};
use pm_core::cluster_rules::{
    cluster_branch_name, cluster_id_for_name, is_auto_cluster_id, new_cluster_fm, validate_cluster_name, CLUSTER_MEMBER_REJECT_STATUSES,
    CLUSTER_STATUS_OPEN,
};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::identity_args::Identity;
use pm_core::ticket_rules::is_valid_ticket_id;
use pm_infra::cluster_binding::{cluster_drop_branch, cluster_ensure_branch, cluster_new_base_branch, cluster_overlap_material, slot_material_repo};
use pm_infra::cluster_store::cluster_members;
use pm_infra::ctx::Ctx;
use pm_infra::fs::{is_absent, FsError};
use pm_infra::home_docs::spike_problem;
use pm_infra::lease_store::read_lease_rows_once;
use pm_infra::paths::{display, rel_to_repo};
use pm_infra::record_push::{push_record_saying, record_pending, Edits, Place, Planned};
use pm_infra::ticket_store::{
    cluster_of_record, cluster_record_path, cluster_tickets, find_ticket_exact, load_cluster, load_ticket_soft, read_ticket, write_cluster,
    write_ticket,
};
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

/// Rust 판에만 있는 묶음 기록 형식 오류의 이름.
const CLUSTER_RECORD_ERROR: &str = "묶음 기록";
const DRAFT_STATUS: &str = "draft";
const NONE_SHOWN: &str = "—";

/// `cmd_cluster`.
pub(crate) fn cmd_cluster(ctx: &Ctx, command: &ClusterCommand) -> Result<Exit, PmError> {
    match command {
        ClusterCommand::New(args) => cmd_cluster_new(ctx, args),
        ClusterCommand::Show { name } => cmd_cluster_show(ctx, name),
    }
}

fn reject(ctx: &Ctx, line: &str) -> Exit {
    ctx.out.err_line(line);
    Exit::Rejected
}

/// `--tickets` 를 쉼표로 나눠 앞뒤 공백을 떼고 빈 항목과 겹치는 ID 를 뺀다. ID 형식이 아니면 그 항목의 거절 글.
fn parse_members(raw: &str) -> Result<Vec<String>, String> {
    let mut members: Vec<String> = Vec::new();
    for item in raw.split(',') {
        let tid = py_strip(item);
        if tid.is_empty() || members.iter().any(|member| member == tid) {
            continue;
        }
        if !is_valid_ticket_id(tid) {
            return Err(format!("[중단] 티켓 ID 형식이 아니다: {}", py_repr_str(tid)));
        }
        members.push(tid.to_string());
    }
    Ok(members)
}

/// 확인한 멤버 — ID, 경로, 머리말, 본문, 옛 묶음.
struct Member {
    tid: String,
    path: PathBuf,
    fm: Value,
    body: String,
    owner: Option<String>,
}

/// 만든 묶음. 멤버, draft 인 멤버, 통합 브랜치의 설명.
struct NewCluster {
    members: Vec<Member>,
    drafts: Vec<String>,
    branch_note: String,
}

/// 이 명령이 새로 만든 통합 브랜치.
struct MadeBranch {
    tree: PathBuf,
    commit: String,
    note: String,
}

/// `str(fm.get(key) or '').strip()`.
fn stripped(fm: &Value, key: &str) -> String {
    match fm.get(key) {
        Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
        _ => String::new(),
    }
}

fn set_key(fm: &mut Value, key: &str, value: Value) -> Result<(), PmError> {
    let Value::Map(entries) = fm else {
        return Err(EngineError::new("형식 오류", format!("머리말이 매핑이 아니다 ({})", fm.type_name())).into());
    };
    match entries.iter_mut().find(|(name, _)| matches!(name, Value::Str(k) if k == key)) {
        Some((_, slot)) => *slot = value,
        None => entries.push((Value::Str(key.to_string()), value)),
    }
    Ok(())
}

/// `_cluster_release_member(home, cluster, tid)` — 옛 묶음 기록에서 멤버를 뺀다. 발행이 만든 크기 1 묶음 기록(이름이 티켓 ID, 브랜치
/// 없음)이 비면 파일을 지운다(없음은 이미 원하는 상태).
fn release_member(ctx: &Ctx, edits: &mut Edits, owner: &str, tid: &str) -> Result<(), PmError> {
    let Some(mut fm) = load_cluster(&ctx.home, owner, ctx.out)? else { return Ok(()) };
    let members: Vec<String> = cluster_tickets(&fm).into_iter().filter(|member| member != tid).collect();
    set_key(&mut fm, "tickets", Value::Seq(members.iter().map(|member| Value::Str(member.clone())).collect()))?;
    if members.is_empty() && is_auto_cluster_id(owner).is_some() && field_is_empty(&fm, "branch") {
        return edits.remove(&cluster_record_path(&ctx.home, owner));
    }
    write_cluster(edits, &ctx.home, &fm).map(|_| ())
}

/// `not fm.get(key)` — 칸이 없거나 거짓 값인가.
fn field_is_empty(fm: &Value, key: &str) -> bool {
    !fm.get(key).is_some_and(Value::truthy)
}

/// Python `f"{value}"` — None 은 `None`.
fn shown<T: std::fmt::Display>(value: Option<T>) -> String {
    value.map_or_else(|| "None".to_string(), |value| value.to_string())
}

/// `_cmd_cluster_new`.
fn cmd_cluster_new(ctx: &Ctx, args: &ClusterNewArgs) -> Result<Exit, PmError> {
    if let Some(reason) = validate_cluster_name(&args.name) {
        return Ok(reject(ctx, &format!("[중단] {reason}")));
    }
    let identity = execution_actor(ctx, args.repo.as_deref(), args.slot, args.task.as_deref())?;
    if claim_code_tree(ctx, identity.as_ref())?.is_none() {
        return Ok(reject(
            ctx,
            "[중단] cluster new 는 통합 브랜치를 만들 코드 트리를 명시로 받는다 — `--task <task>`(task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가)를 지정하라.",
        ));
    }
    let identity = identity.expect("코드 트리가 있으면 실행 정체성이 있다");
    let cluster = cluster_id_for_name(&args.name);
    if py_strip(&args.tickets).is_empty() {
        return Ok(reject(ctx, "[중단] cluster new 에는 `--tickets T-...,T-...` 가 필수다 — 묶음 선언은 PM 이 한다(엔진은 자동으로 묶지 않는다)."));
    }
    let members = match parse_members(py_strip(&args.tickets)) {
        Ok(members) => members,
        Err(line) => return Ok(reject(ctx, &line)),
    };
    if members.is_empty() {
        return Ok(reject(ctx, "[중단] `--tickets` 에 유효한 티켓 ID 가 없다"));
    }
    let spike = args.spike.as_deref().map(py_strip).filter(|spike| !spike.is_empty()).map(str::to_string);
    if let Some(problem) = spike.as_deref().map(|spike| spike_problem(&ctx.home, spike, true)).transpose()?.flatten() {
        return Err(stop(problem));
    }
    let branch = cluster_branch_name(&cluster);
    let leases = read_lease_rows_once(&ctx.home).map_err(EngineError::from)?;
    let mut made: Option<MadeBranch> = None;
    let recorded = push_record_saying(ctx, Place::Board, &mut |ctx, edits| {
        new_plan(ctx, edits, &identity, &cluster, &branch, &members, spike.as_deref(), &mut made)
    });
    if let (false, Some(made)) = (matches!(recorded, Ok(Ok(_))) || record_pending(ctx, Place::Board)?, &made) {
        if let Err(error) = cluster_drop_branch(ctx, &made.tree, &branch, &made.commit) {
            ctx.out.err_line(&format!("  ⚠ 방금 만든 통합 브랜치 {branch} 를 지우지 못했다: {}", crate::record::reason(&error)));
        }
    }
    let (NewCluster { members: members_found, drafts, branch_note }, note) = match recorded? {
        Ok(recorded) => (recorded.done, recorded.note),
        Err(exit) => return Ok(exit),
    };
    ctx.out.line(&format!(
        "created {cluster} ({}) — 멤버 {}: {}{note}",
        rel_to_repo(&ctx.home, &cluster_record_path(&ctx.home, &cluster)),
        members.len(),
        members.join(", ")
    ));
    ctx.out.line(&format!("  통합 브랜치 {branch} — {branch_note}"));
    if let Some(spike) = &spike {
        ctx.out.line(&format!("  설계 spike: {spike}"));
    }
    if !drafts.is_empty() {
        ctx.out.err_line(&format!("  ⚠ draft 멤버 {}건({}) — 본문의 빈 절을 채운 뒤 `pm board promote` 로 승격한다.", drafts.len(), drafts.join(", ")));
    }
    let repo = slot_material_repo(&ctx.home, &leases, identity.repo.as_deref(), identity.task.as_deref())?;
    let touches: Vec<(String, Option<Value>)> = members_found.iter().map(|member| (member.tid.clone(), member.fm.get("touches").cloned())).collect();
    for line in cluster_overlap_material(&ctx.home, ctx.out, &leases, &touches, repo.as_deref())? {
        ctx.out.err_line(&line);
    }
    Ok(Exit::Success)
}

/// 묶음 기록 유무, 멤버 확인, 기준·통합 브랜치, 기록과 명세 쓰기.
#[allow(clippy::too_many_arguments)]
fn new_plan(
    ctx: &Ctx,
    edits: &mut Edits,
    identity: &Identity,
    cluster: &str,
    branch: &str,
    members: &[String],
    spike: Option<&str>,
    made: &mut Option<MadeBranch>,
) -> Result<Planned<NewCluster>, PmError> {
    let record_path = cluster_record_path(&ctx.home, cluster);
    if path_exists(&record_path)? {
        return Ok(Planned::Stop(reject(
            ctx,
            &format!("[중단] 이미 있는 묶음 기록: {} (멤버 조회는 `cluster show`)", rel_to_repo(&ctx.home, &record_path)),
        )));
    }
    let mut resolved: Vec<Member> = Vec::new();
    let mut drafts: Vec<String> = Vec::new();
    for tid in members {
        let Some((status, path)) = find_ticket_exact(&ctx.home, tid)? else {
            ctx.out.err_line(&format!("[중단] ticket not found: {tid}"));
            return Ok(Planned::Stop(Exit::UsageError));
        };
        if CLUSTER_MEMBER_REJECT_STATUSES.contains(&status.as_str()) {
            return Ok(Planned::Stop(reject(ctx, &format!("[중단] 종결 티켓은 클러스터 멤버가 아니다: {tid} ({status}/)"))));
        }
        let (fm, body) = read_ticket(edits, &ctx.home, &path)?;
        let owner = cluster_of_record(&ctx.home, tid, ctx.out)?;
        if let Some(owner) = owner.as_deref().filter(|owner| *owner != cluster) {
            let size = cluster_members(&ctx.home, owner, ctx.out)?.len();
            if size > 1 {
                return Ok(Planned::Stop(reject(
                    ctx,
                    &format!(
                        "[중단] {tid} 는 이미 다른 묶음의 멤버다: {owner}(멤버 {size}) — 소속 이동은 엔진이 조용히 하지 않는다(옛 묶음을 먼저 정리하라)."
                    ),
                )));
            }
        }
        if status == DRAFT_STATUS {
            drafts.push(tid.clone());
        }
        resolved.push(Member { tid: tid.clone(), path, fm, body, owner });
    }
    let (tree, current) = publish_base_branch(ctx, Some(identity))?;
    let Some(tree) = tree else {
        return Ok(Planned::Stop(reject(
            ctx,
            &format!(
                "[중단] 코드 트리를 해소하지 못했다 — 정체성 (repo={} · slot={} · task={}) 이 슬롯 대여 기록의 활성 슬롯과 조인되지 않는다. `pm config status` 로 슬롯을 확인한 뒤 다시 실행하라.",
                shown(identity.repo.as_deref()),
                shown(identity.slot),
                shown(identity.task.as_deref())
            ),
        )));
    };
    let base = match cluster_new_base_branch(ctx, &tree, branch, current.as_deref())? {
        Ok(base) => base,
        Err(reason) => return Ok(Planned::Stop(reject(ctx, &format!("[중단] {reason}")))),
    };
    let branch_note = match cluster_ensure_branch(ctx, &tree, branch, &base)? {
        // 다시 짤 때는 앞에서 만든 브랜치가 이미 있다.
        Ok((note, None)) => made.as_ref().map_or(note, |made| made.note.clone()),
        Ok((note, Some(commit))) => {
            *made = Some(MadeBranch { tree: tree.clone(), commit, note: note.clone() });
            note
        }
        Err(reason) => return Ok(Planned::Stop(reject(ctx, &format!("[중단] {reason}")))),
    };
    let tid_list: Vec<String> = members.to_vec();
    let record = new_cluster_fm(cluster, &tid_list, Some(&base), Some(branch), spike);
    write_cluster(edits, &ctx.home, &record)?;
    for member in &mut resolved {
        if stripped(&member.fm, "cluster") != cluster {
            set_key(&mut member.fm, "cluster", Value::Str(cluster.to_string()))?;
            write_ticket(edits, &member.path, &member.fm, &member.body)?;
        }
        if let Some(owner) = member.owner.as_deref().filter(|owner| *owner != cluster) {
            release_member(ctx, edits, owner, &member.tid)?;
        }
    }
    Ok(Planned::Go { message: format!("cluster new {cluster}"), done: NewCluster { members: resolved, drafts, branch_note } })
}

/// 링크를 따라가는 있음 확인 — 없음은 `NotFound`·`NotADirectory` 뿐.
fn path_exists(path: &Path) -> Result<bool, PmError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(EngineError::from(FsError::Io { error, path: Some(display(path)), path2: None }).into()),
    }
}

/// `_cmd_cluster_show` — 선언 값 그대로와 멤버의 지금 상태. 없으면 rc 2.
fn cmd_cluster_show(ctx: &Ctx, name: &str) -> Result<Exit, PmError> {
    let home = read_home(&ctx.home, "cluster show", ctx.out)?;
    let cluster = cluster_id_for_name(name);
    let Some(fm) = load_cluster(&home, &cluster, ctx.out)? else {
        ctx.out.err_line(&format!("cluster not found: {cluster}"));
        return Ok(Exit::UsageError);
    };
    let budget: Vec<(Value, Value)> = match fm.get("budget") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Map(entries)) => entries.clone(),
        Some(_) => {
            return Err(EngineError::new(
                CLUSTER_RECORD_ERROR,
                format!("묶음 기록 형식 오류: {}: budget 이 매핑이 아니다", display(&cluster_record_path(&home, &cluster))),
            )
            .into())
        }
    };
    let declared = cluster_tickets(&fm);
    let status = match fm.get("status") {
        Some(value) if value.truthy() => py_str(value),
        _ => CLUSTER_STATUS_OPEN.to_string(),
    };
    let or_dash = |key: &str| match fm.get(key) {
        Some(value) if value.truthy() => py_str(value),
        _ => NONE_SHOWN.to_string(),
    };
    ctx.out.line(&format!("-- {cluster} ({status} · 멤버 {}) --", declared.len()));
    ctx.out.line(&format!("  base_branch: {}", or_dash("base_branch")));
    let branch = stripped(&fm, "branch");
    ctx.out.line(&format!("  branch: {}", if branch.is_empty() { NONE_SHOWN } else { &branch }));
    ctx.out.line(&format!("  spike: {}", or_dash("spike")));
    let pairs: Vec<String> = budget.iter().map(|(key, value)| format!("{}={}", py_str(key), py_str(value))).collect();
    ctx.out.line(&format!("  budget: {}", if pairs.is_empty() { NONE_SHOWN.to_string() } else { pairs.join(" · ") }));
    for tid in declared {
        let Some((member_status, path)) = find_ticket_exact(&home, &tid)? else {
            ctx.out.line(&format!("  {tid}  (부재)"));
            continue;
        };
        let title = match load_ticket_soft(&home, &path, ctx.out).and_then(|(fm, _)| fm.get("title").cloned()) {
            Some(value) if value.truthy() => py_str(&value),
            _ => String::new(),
        };
        ctx.out.line(&format!("  {tid}  {member_status}  {title}"));
    }
    Ok(Exit::Success)
}
