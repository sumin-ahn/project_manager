//! 묶음 연결 확인과 발행 재료 (Python `app/cluster_binding.py` 의 `cluster_complete_binding_problem`, `cluster_binding_problem`,
//! `_cluster_branch_state`, 겹침 재료, `slot_material_repo`, `cluster new` 의 기준 브랜치와 통합 브랜치 만들기, Python
//! `cli/board_cluster._cluster_overlap_material`).
//!
//! `cluster new` 가 통합 브랜치를 만들 수 없으면 첫 쓰기 전에 거절한다(Python 은 묶음 기록을 쓰고 rc 0, 다른 동작 D1).
//!
//! 대여 기록은 명령 처음에 한 번 읽은 값(`LeaseRows`)을 받는다. Python 의 "대여 기록 읽을 수 없음" 갈래는 옮기지 않는다(T-1110,
//! 손상은 읽을 때 엔진 오류다). 브랜치 확인의 git 실행 실패도 엔진 오류다(`show-ref` 종료 코드 2 이상은 판정 못함 글).

use crate::areas_store::registered_repo_names;
use crate::branch_store::{read_branch_parent, record_branch_parent};
use crate::ctx::Ctx;
use crate::worktree_git::{received, SlotGit};
use crate::fs::{is_absent, is_dir, FsError};
use crate::git::{GitRunner, BOARD_GIT_TIMEOUT};
use crate::lease_store::{repo_slot_state_counts, session_coordinates, LeaseRows};
use crate::out::Out;
use crate::paths::{display, resolve_lenient, tickets_dir};
use crate::repo_coordinates::{canonicalize_path_notation, normalize_repo_path, RepoCoordError};
use crate::ticket_store::{
    all_clusters_strict, cluster_tickets, find_ticket_exact, load_cluster, load_ticket_soft, record_id, sorted_glob,
};
use pm_core::cluster_rules::{cluster_id_for_name, CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::ticket_rules::{normalized_touches, touch_notation, touch_paths_overlap, ACTIVE_STATUS_DIRS};
use pm_pycompat::pyfmt::{py_repr_str_list, py_str, py_strip};
use pm_pycompat::pyjson::py_str_or_empty;
use pm_pycompat::pyyaml::Value;
use std::collections::BTreeSet;
use std::path::Path;

/// 겹침 재료의 머리 줄과 줄 예산.
const PUBLISH_OVERLAP_HEADER: &str = "=== ⚠ 발행 touches 겹침 (다른 활성/draft 티켓) ===";
const PUBLISH_OVERLAP_PATH_LIMIT: usize = 8;
const PUBLISH_OVERLAP_ID_LIMIT: usize = 6;
const PUBLISH_OVERLAP_TOTAL_LINE_BUDGET: usize = 9;
/// `show-ref --verify --quiet` 의 "있음"·"없음" 밖(판정 못함)의 시작 종료 코드.
const SHOW_REF_UNDECIDED: i32 = 2;

/// `str(fm.get(key) or '').strip()`.
fn stripped(fm: &Value, key: &str) -> String {
    match fm.get(key) {
        Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
        _ => String::new(),
    }
}

/// `str(row.get('id') or '<id 없음>')` — 앞뒤 공백을 떼지 않는다.
fn shown_id(fm: &Value, missing: &str) -> String {
    match fm.get("id") {
        Some(value) if value.truthy() => py_str(value),
        _ => missing.to_string(),
    }
}

/// 완료 호출이 티켓의 정확한 묶음에 연결되지 않은 이유(없으면 None). `cluster_close` 는 지금 종결하는 묶음이고, 직접 완료하면 없다.
pub fn cluster_complete_binding_problem(
    home: &Home,
    out: &Out,
    tid: &str,
    ticket_fm: &Value,
    cluster_close: Option<&str>,
) -> Result<Option<String>, EngineError> {
    let binding = cluster_close.filter(|value| !value.is_empty()).map(cluster_id_for_name);
    let declared_raw = stripped(ticket_fm, "cluster");
    let declared = (!declared_raw.is_empty()).then(|| cluster_id_for_name(&declared_raw));
    let records = match all_clusters_strict(home, out)? {
        Ok(records) => records,
        Err(problem) => return Ok(Some(problem)),
    };
    let owners: Vec<&Value> = records.iter().filter(|record| cluster_tickets(record).iter().any(|m| m == tid)).collect();
    if owners.is_empty() && declared.is_none() {
        let legacy = cluster_id_for_name(tid);
        if let Some(binding) = binding.filter(|binding| *binding != legacy) {
            return Ok(Some(format!(
                "cluster 연결 {binding}을 검증할 묶음 기록이 없다 — 묶음 기록 없는 legacy 티켓의 크기 1 해석은 {legacy}이다"
            )));
        }
        return Ok(None);
    }
    if owners.len() != 1 {
        let ids: Vec<String> = owners.iter().map(|row| shown_id(row, "<id 없음>")).collect();
        let shown = if ids.is_empty() { py_repr_str_list(&["없음"]) } else { py_repr_str_list(&ids) };
        return Ok(Some(format!("묶음 기록 owner가 정확히 하나가 아니다: {shown} — 멤버십을 복구한 뒤 묶음 종결을 다시 실행하라")));
    }
    let record = owners[0];
    let owner_raw = record_id(record);
    let owner = if owner_raw.is_empty() { String::new() } else { cluster_id_for_name(&owner_raw) };
    let members = cluster_tickets(record);
    let mut unique = members.clone();
    unique.sort();
    unique.dedup();
    if owner.is_empty() || unique.len() != members.len() || members.is_empty() {
        let shown = if owner.is_empty() { "<id 없음>" } else { owner.as_str() };
        return Ok(Some(format!("{shown} 묶음 기록의 멤버 집합이 비었거나 중복됐다")));
    }
    if declared.as_deref() != Some(owner.as_str()) {
        return Ok(Some(format!(
            "티켓 cluster 역참조({})와 묶음 기록 owner({owner})가 일치하지 않는다",
            declared.as_deref().unwrap_or("없음")
        )));
    }
    if binding.as_deref() != Some(owner.as_str()) {
        return Ok(Some(format!(
            "활성 cluster 멤버는 direct complete할 수 없다 — `pm finish` 묶음 종결의 exact 연결 {owner}가 필요하다"
        )));
    }
    if stripped(record, "status") == "closed" {
        return Ok(Some(format!("{owner} 묶음 기록은 closed인데 {tid}가 claimed다 — 모순을 complete로 덮지 않는다")));
    }
    for member in &members {
        let Some((_, path)) = find_ticket_exact(home, member)? else {
            return Ok(Some(format!("{owner} 멤버 {member} 티켓을 찾지 못했다")));
        };
        let member_fm = load_ticket_soft(home, &path, out).map(|(fm, _)| fm).unwrap_or(Value::Map(Vec::new()));
        let member_cluster = stripped(&member_fm, "cluster");
        if member_cluster.is_empty() || cluster_id_for_name(&member_cluster) != owner {
            let shown = if member_cluster.is_empty() { "없음" } else { member_cluster.as_str() };
            return Ok(Some(format!("{owner} 멤버 {member}의 cluster 역참조가 일치하지 않는다: {shown}")));
        }
        let member_owners: Vec<String> = records
            .iter()
            .filter(|row| cluster_tickets(row).iter().any(|m| m == member))
            .map(|row| match row.get("id") {
                Some(value) if value.truthy() => py_str(value),
                _ => String::new(),
            })
            .collect();
        if member_owners != [owner.clone()] {
            return Ok(Some(format!("{member}가 여러 묶음 기록에 귀속됐다: {}", py_repr_str_list(&member_owners))));
        }
    }
    Ok(None)
}

/// `cluster_binding_problem(home, cluster, tree=)` — 묶음 기록의 `branch`·`base_branch` 연결을 읽기로 확인한다. `tree` 가 있으면 그
/// 트리에서만, 없으면 대여 행의 슬롯마다 두 브랜치를 보고 둘 다 가진 저장소가 정확히 하나인지 본다.
pub fn cluster_binding_problem(
    git: &dyn GitRunner,
    home: &Home,
    out: &Out,
    leases: &LeaseRows,
    cluster: &str,
    tree: Option<&Path>,
) -> Result<Option<String>, EngineError> {
    let record = load_cluster(home, cluster, out)?.unwrap_or(Value::Map(Vec::new()));
    let branch = stripped(&record, "branch");
    let base = stripped(&record, "base_branch");
    if branch.is_empty() || base.is_empty() {
        return Ok(Some(format!(
            "{cluster}는 제품 브랜치에 연결되지 않은 묶음 기록이다. 기존 `pm board cluster new <ticket-group> --tickets <티켓들> --task <task>`(task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가)으로 명시적으로 다시 연결하라"
        )));
    }
    if let Some(tree) = tree {
        let both = cluster_branch_state(git, tree, &branch)? == Some(true) && cluster_branch_state(git, tree, &base)? == Some(true);
        return Ok((!both).then(|| {
            format!("{cluster}의 branch {branch} 또는 base_branch {base}를 제품 트리 {}에서 확인하지 못했다", display(tree))
        }));
    }
    // 한 저장소의 작업 폴더는 브랜치를 함께 쓰므로 저장소마다 한 번 본다.
    let (mut repositories, mut seen) = (BTreeSet::new(), BTreeSet::new());
    for row in leases.dict_rows() {
        let slot = py_strip(&py_str_or_empty(row.get("slot"))).to_string();
        if slot.is_empty() {
            continue;
        }
        let folder = crate::paths::slot_path(home, &slot);
        if !exists(&folder.join(".git"))? {
            continue;
        }
        let output = git.run(&folder, &["rev-parse", "--git-common-dir"], &[], Some(BOARD_GIT_TIMEOUT))?;
        let common = (output.code == 0).then(|| resolve_lenient(&folder.join(py_strip(&output.stdout)))).transpose()?;
        if common.as_ref().is_some_and(|common| !seen.insert(common.clone())) {
            continue;
        }
        let (Some(branch_state), Some(base_state)) =
            (cluster_branch_state(git, &folder, &branch)?, cluster_branch_state(git, &folder, &base)?)
        else {
            return Ok(Some(format!("{cluster}의 제품 브랜치를 관측하지 못했다: {}", display(&folder))));
        };
        if branch_state && base_state {
            let Some(common) = common else {
                return Ok(Some(format!("{cluster} 제품 저장소 근거를 읽지 못했다: {}", display(&folder))));
            };
            repositories.insert(display(&common));
        }
    }
    if repositories.len() != 1 {
        return Ok(Some(format!(
            "{cluster}의 branch {branch}·base_branch {base}를 가진 제품 저장소가 정확히 하나가 아니다 ({}개). 명시 연결을 확인하라",
            repositories.len()
        )));
    }
    Ok(None)
}

/// 링크를 따라가는 있음 확인 — 없음은 `NotFound`·`NotADirectory` 뿐.
fn exists(path: &Path) -> Result<bool, EngineError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::Io { error, path: Some(display(path)), path2: None }.into()),
    }
}

/// `_cluster_branch_state(tree, branch)` — 그 트리에 브랜치가 있는가. `show-ref` 종료 코드 2 이상은 판정 못함(None), git 실행
/// 실패는 엔진 오류다.
pub fn cluster_branch_state(git: &dyn GitRunner, tree: &Path, branch: &str) -> Result<Option<bool>, EngineError> {
    let reference = format!("refs/heads/{branch}");
    let output = git.run(tree, &["show-ref", "--verify", "--quiet", &reference], &[], Some(BOARD_GIT_TIMEOUT))?;
    Ok((output.code < SHOW_REF_UNDECIDED).then_some(output.code == 0))
}

/// `slot_material_repo(home, explicit_repo, session)` — 명시 저장소, 세션의 대여 행 좌표, 하나뿐인 등록 저장소 순.
pub fn slot_material_repo(home: &Home, leases: &LeaseRows, explicit_repo: Option<&str>, session: Option<&str>) -> Result<Option<String>, EngineError> {
    if let Some(repo) = explicit_repo.filter(|repo| !repo.is_empty()) {
        return Ok(Some(repo.to_string()));
    }
    if let (Some(repo), _) = session_coordinates(leases, session)? {
        if !repo.is_empty() {
            return Ok(Some(repo));
        }
    }
    let registered = registered_repo_names(home)?;
    Ok(if registered.len() == 1 { registered.into_iter().next() } else { None })
}

/// `_fold_publish_touches` — 발행 시점 좌표(접두를 확인해 떼고 표기를 맞춤). 확인 못 한 항목은 뺀다.
fn fold_publish_touches(home: &Home, items: &[String]) -> Result<Vec<String>, EngineError> {
    let mut folded: Vec<String> = Vec::new();
    for item in items {
        let normalized = match normalize_repo_path(item, &home.root) {
            Ok(normalized) => normalized,
            Err(RepoCoordError::Coordinate(_)) => continue,
            Err(RepoCoordError::Engine(error)) => return Err(error),
        };
        if let Some(value) = touch_notation(&canonicalize_path_notation(normalized.as_str())) {
            if value != "." && !folded.contains(&value) {
                folded.push(value);
            }
        }
    }
    Ok(folded)
}

/// `_publish_overlap_candidates(home, (tid,))` — 활성 상태의 다른 티켓(이름 순, 못 읽으면 경고 뒤 건너뜀).
fn overlap_candidates(home: &Home, out: &Out, exclude: &[&str]) -> Result<Vec<(String, Value)>, EngineError> {
    let mut candidates = Vec::new();
    for dir in ACTIVE_STATUS_DIRS.iter().map(|status| tickets_dir(home).join(status)) {
        if !is_dir(&dir).map_err(EngineError::from)? {
            continue;
        }
        for path in sorted_glob(&dir, "*.md")? {
            let Some((fm, _)) = load_ticket_soft(home, &path, out) else { continue };
            let tid = stripped(&fm, "id");
            if tid.is_empty() || exclude.contains(&tid.as_str()) {
                continue;
            }
            candidates.push((tid, fm));
        }
    }
    Ok(candidates)
}

/// `_format_publish_overlap_material` — 경로별 겹침을 줄 예산 안에서 쓴다. 겹침이 없으면 빈 목록.
fn format_overlap_material(per_path: Vec<(String, BTreeSet<String>)>, idle_count: Option<usize>) -> Vec<String> {
    if per_path.is_empty() {
        return Vec::new();
    }
    let mut ordered = per_path;
    ordered.sort_by(|(a_path, a_ids), (b_path, b_ids)| (a_ids.len(), a_path).cmp(&(b_ids.len(), b_path)));
    let slot_line = idle_count
        .map(|count| format!("  가용(idle) 슬롯 {count}개 — 겹침이 곧 직렬 근거는 아니다(슬롯 분리로 병렬 가능)"));
    let reserved = 1 + usize::from(slot_line.is_some());
    let path_budget = PUBLISH_OVERLAP_PATH_LIMIT.min(PUBLISH_OVERLAP_TOTAL_LINE_BUDGET.saturating_sub(reserved));
    let (shown, hidden) = if ordered.len() <= path_budget {
        (ordered.len(), 0)
    } else {
        let shown = path_budget.saturating_sub(1);
        (shown, ordered.len() - shown)
    };
    let mut lines = vec![PUBLISH_OVERLAP_HEADER.to_string()];
    for (path, ids) in &ordered[..shown] {
        let ids: Vec<&String> = ids.iter().collect();
        let head = ids.iter().take(PUBLISH_OVERLAP_ID_LIMIT).map(|id| id.as_str()).collect::<Vec<_>>().join(", ");
        let suffix =
            if ids.len() > PUBLISH_OVERLAP_ID_LIMIT { format!(" 외 {}건", ids.len() - PUBLISH_OVERLAP_ID_LIMIT) } else { String::new() };
        lines.push(format!("  {path}: {}건 겹침 ({head}{suffix})", ids.len()));
    }
    if hidden > 0 {
        lines.push(format!("  … 외 {hidden}개 경로"));
    }
    lines.extend(slot_line);
    lines
}

/// `_publish_overlap_material(home, tid, touches, repo)` — touches 겹침과 가용 슬롯 재료 줄(표준 오류에 쓴다). 겹침이 없으면 빈 목록.
pub fn publish_overlap_material(
    home: &Home,
    out: &Out,
    leases: &LeaseRows,
    tid: &str,
    touches: Option<&Value>,
    repo: Option<&str>,
) -> Result<Vec<String>, EngineError> {
    let Some(own_items) = normalized_touches(touches.unwrap_or(&Value::Null)).filter(|items| !items.is_empty()) else {
        return Ok(Vec::new());
    };
    let own = fold_publish_touches(home, &own_items)?;
    if own.is_empty() {
        return Ok(Vec::new());
    }
    let mut per_path: Vec<(String, BTreeSet<String>)> = own.iter().map(|path| (path.clone(), BTreeSet::new())).collect();
    for (other_id, other_fm) in overlap_candidates(home, out, &[tid])? {
        let Some(other_items) = normalized_touches(other_fm.get("touches").unwrap_or(&Value::Null)).filter(|i| !i.is_empty()) else {
            continue;
        };
        let other = fold_publish_touches(home, &other_items)?;
        for (own_path, ids) in per_path.iter_mut() {
            if other.iter().any(|other_path| touch_paths_overlap(own_path, other_path)) {
                ids.insert(other_id.clone());
            }
        }
    }
    let nonzero: Vec<(String, BTreeSet<String>)> = per_path.into_iter().filter(|(_, ids)| !ids.is_empty()).collect();
    let idle = match repo {
        None => None,
        Some(repo) => repo_slot_state_counts(leases, repo).map(|counts| counts.get("idle").copied().unwrap_or(0)),
    };
    Ok(format_overlap_material(nonzero, idle))
}

/// 묶음 멤버의 발행 좌표(멤버 차례, 멤버마다 접은 touches).
fn folded_members(home: &Home, members: &[(String, Option<Value>)]) -> Result<Vec<(String, Vec<String>)>, EngineError> {
    let mut folded = Vec::new();
    for (tid, touches) in members {
        let items = normalized_touches(touches.as_ref().unwrap_or(&Value::Null)).unwrap_or_default();
        let paths = if items.is_empty() { Vec::new() } else { fold_publish_touches(home, &items)? };
        folded.push((tid.clone(), paths));
    }
    Ok(folded)
}

/// `_cluster_overlap_material(home, members, repo)` — `cluster new` 의 판단 재료: 묶음 밖 겹침과 가용 슬롯 줄, 묶음 안 겹침 한 줄.
/// 후보에서 멤버 전부를 뺀다. 멤버의 touches 가 하나도 접히지 않으면 빈 목록이다.
pub fn cluster_overlap_material(
    home: &Home,
    out: &Out,
    leases: &LeaseRows,
    members: &[(String, Option<Value>)],
    repo: Option<&str>,
) -> Result<Vec<String>, EngineError> {
    let folded = folded_members(home, members)?;
    let mut own_paths: Vec<String> = Vec::new();
    for path in folded.iter().flat_map(|(_, paths)| paths) {
        if !own_paths.contains(path) {
            own_paths.push(path.clone());
        }
    }
    if own_paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut per_path: Vec<(String, BTreeSet<String>)> = own_paths.iter().map(|path| (path.clone(), BTreeSet::new())).collect();
    let exclude: Vec<&str> = folded.iter().map(|(tid, _)| tid.as_str()).collect();
    for (other_id, other_fm) in overlap_candidates(home, out, &exclude)? {
        let Some(other_items) = normalized_touches(other_fm.get("touches").unwrap_or(&Value::Null)).filter(|i| !i.is_empty()) else {
            continue;
        };
        let other = fold_publish_touches(home, &other_items)?;
        for (own_path, ids) in per_path.iter_mut() {
            if other.iter().any(|other_path| touch_paths_overlap(own_path, other_path)) {
                ids.insert(other_id.clone());
            }
        }
    }
    let nonzero: Vec<(String, BTreeSet<String>)> = per_path.into_iter().filter(|(_, ids)| !ids.is_empty()).collect();
    let idle = match repo {
        None => None,
        Some(repo) => repo_slot_state_counts(leases, repo).map(|counts| counts.get("idle").copied().unwrap_or(0)),
    };
    let mut lines = format_overlap_material(nonzero, idle);
    let mut internal: Vec<(String, Vec<String>)> = Vec::new();
    for path in &own_paths {
        let mut sharing: Vec<String> = folded
            .iter()
            .filter(|(_, paths)| paths.iter().any(|item| touch_paths_overlap(path, item)))
            .map(|(tid, _)| tid.clone())
            .collect();
        sharing.sort();
        if sharing.len() > 1 {
            internal.push((path.clone(), sharing));
        }
    }
    if !internal.is_empty() {
        internal.sort();
        let shown = &internal[..internal.len().min(CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT)];
        let detail = shown.iter().map(|(path, ids)| format!("{path}: {}", ids.join(", "))).collect::<Vec<_>>().join(" · ");
        let remainder = internal.len() - shown.len();
        let suffix = if remainder > 0 { format!(" 외 {remainder}개 경로") } else { String::new() };
        if lines.is_empty() {
            lines.push(PUBLISH_OVERLAP_HEADER.to_string());
        }
        lines.push(format!("  클러스터 내부 겹침 {}개 경로 ({detail}{suffix}) — 묶음 근거(반대 근거 아님)", internal.len()));
    }
    Ok(lines)
}

/// `_cluster_new_base_branch(tree, branch, current)` — 묶음 기록에 적을 기준 브랜치. 묶음 브랜치가 있으면 그 부모 기록, 없으면 지목
/// 트리의 지금 브랜치(`current`). 정하지 못하면 `Ok(Err(멈춤 사유))`, 부모 기록이 반쪽이면 `BranchParentError` 엔진 오류다.
pub fn cluster_new_base_branch(ctx: &Ctx, tree: &Path, branch: &str, current: Option<&str>) -> Result<Result<String, String>, PmError> {
    let shown = display(tree);
    let Some(exists) = cluster_branch_state(ctx.git, tree, branch)? else {
        return Ok(Err(format!("묶음 브랜치 {branch} 의 실재를 판정하지 못했다(코드 git 판정 불능: {shown}) — 아무것도 쓰지 않았다.")));
    };
    if exists {
        let git = SlotGit::new(ctx.git, ctx.env, tree)?;
        return Ok(match read_branch_parent(&git, branch)? {
            Some(record) => Ok(record.name),
            None => Err(format!(
                "묶음 브랜치 {branch} 가 이미 있는데 부모 기록 `branch.{branch}.pm-parent` 가 없어 기준 브랜치를 정하지 못한다(지목 트리: {shown}) — 아무것도 쓰지 않았다. 그 브랜치를 든 작업 폴더에서 `pm worktree rebase <슬롯> --task <task이름> --onto <통합브랜치>` 로 부모를 기록하거나, 쓰지 않는 브랜치면 지운 뒤 다시 실행하라."
            )),
        });
    }
    Ok(match current {
        Some(current) => Ok(current.to_string()),
        None => Err(format!(
            "묶음 브랜치 {branch} 의 기준 브랜치를 정하지 못했다(지목 트리 {shown} 가 브랜치 위에 있지 않다) — 아무것도 쓰지 않았다."
        )),
    })
}

/// git 받은 글의 마지막 비지 않은 줄.
fn last_line(text: &str) -> String {
    text.lines().map(py_strip).filter(|line| !line.is_empty()).last().unwrap_or_default().to_string()
}

/// `_cluster_ensure_branch(tree, branch, base)` — 통합 브랜치를 만들고(있으면 그대로) 사람이 읽는 한 줄과 새로 만들었으면 그 커밋을 돌려준다. `git branch` 가
/// 실패하면 `Ok(Err(거절 글))`(아무것도 쓰지 않았다, D1). 만든 뒤 기준 커밋을 읽지 못하면 `BranchParentError` 엔진 오류다.
pub fn cluster_ensure_branch(ctx: &Ctx, tree: &Path, branch: &str, base: &str) -> Result<Result<(String, Option<String>), String>, PmError> {
    let shown = display(tree);
    if cluster_branch_state(ctx.git, tree, branch)? == Some(true) {
        return Ok(Ok((format!("이미 있음 ({shown})"), None)));
    }
    let created = ctx.git.run(tree, &["branch", branch, base], &[], Some(BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?;
    if created.code != 0 {
        return Ok(Err(format!(
            "통합 브랜치 {branch} 를 만들지 못했다(기점 {base} · {shown}): {}. 아무것도 쓰지 않았다.",
            last_line(&received(&created))
        )));
    }
    let git = SlotGit::new(ctx.git, ctx.env, tree)?;
    let revision = format!("{base}^{{commit}}");
    let fork = git.run(&["rev-parse", "--verify", &revision]).map_err(EngineError::from)?;
    if fork.code != 0 {
        return Err(EngineError::new(
            "BranchParentError",
            format!("{branch} 를 만들었지만 기점 {base} 커밋을 읽지 못해 부모를 기록하지 못했다: {}", py_strip(&received(&fork))),
        )
        .into());
    }
    let commit = py_strip(&fork.stdout).to_string();
    record_branch_parent(&git, branch, base, &commit)?;
    Ok(Ok((format!("생성됨 (기점 {base} · 부모 기록 · {shown})"), Some(commit))))
}

/// 방금 만든 통합 브랜치를 지운다(묶음 기록을 올리지 못했다). 그사이 커밋이 얹혔으면 둔다. 부모 기록도 함께 지워진다.
pub fn cluster_drop_branch(ctx: &Ctx, tree: &Path, branch: &str, commit: &str) -> Result<(), PmError> {
    let run = |args: &[&str]| ctx.git.run_fresh(tree, args, &[], Some(BOARD_GIT_TIMEOUT)).map_err(EngineError::from);
    let tip = run(&["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")])?;
    if py_strip(&tip.stdout) != commit {
        return Ok(());
    }
    let deleted = run(&["branch", "-D", branch])?;
    if deleted.code != 0 {
        return Err(EngineError::new("명령 실패", format!("방금 만든 통합 브랜치 {branch} 를 지우지 못했다: {}", last_line(&received(&deleted)))).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! `cluster new` 의 기준 브랜치 판정과 통합 브랜치 만들기(가짜 git). 실제 git 경로는 pm-cli `tests/board_cluster.rs` 가 본다.
    use super::*;
    use crate::git::GitOutput;
    use crate::worktree_pool::fake::*;

    fn show_ref(code: i32) -> impl Fn(&[&str]) -> Option<Result<GitOutput, crate::git::GitError>> {
        move |args| args.starts_with(&["show-ref"]).then(|| ok(code, ""))
    }

    /// 묶음 브랜치가 없으면 지목 트리의 지금 브랜치, 그것도 없으면(분리 HEAD) 멈춤 사유다. show-ref 가 판정하지 못하면 판정 불능 사유다.
    #[test]
    fn base_branch_follows_the_current_branch_when_the_bundle_branch_is_absent() {
        let home = PoolHome::new();
        let tree = home.root().join("work/R_1");
        let absent = FakeGit::new().on(show_ref(1));
        let ctx = home.ctx(&absent);
        assert_eq!(cluster_new_base_branch(&ctx, &tree, "task/x", Some("main")).unwrap(), Ok("main".to_string()));
        let reason = cluster_new_base_branch(&ctx, &tree, "task/x", None).unwrap().unwrap_err();
        assert!(reason.starts_with("묶음 브랜치 task/x 의 기준 브랜치를 정하지 못했다(지목 트리 ") && reason.ends_with("— 아무것도 쓰지 않았다."), "{reason}");
        let undecided = FakeGit::new().on(show_ref(128));
        let reason = cluster_new_base_branch(&home.ctx(&undecided), &tree, "task/x", Some("main")).unwrap().unwrap_err();
        assert!(reason.contains("실재를 판정하지 못했다(코드 git 판정 불능: "), "{reason}");
    }

    /// 묶음 브랜치가 이미 있는데 부모 기록이 없으면 멈춤 사유다(부모 기록 키를 말한다).
    #[test]
    fn base_branch_of_an_existing_branch_needs_its_parent_record() {
        let home = PoolHome::new();
        let tree = home.make_slot("work/R_1");
        let git = FakeGit::new().on(show_ref(0)).on(|args| args.starts_with(&["config"]).then(|| ok(1, "")));
        let reason = cluster_new_base_branch(&home.ctx(&git), &tree, "task/x", Some("main")).unwrap().unwrap_err();
        assert!(reason.contains("부모 기록 `branch.task/x.pm-parent` 가 없어"), "{reason}");
    }

    /// 있는 브랜치는 그대로 두고, `git branch` 실패는 받은 글의 마지막 줄로 거절 글을 만든다(D1, 아무것도 쓰지 않는다).
    #[test]
    fn ensure_branch_keeps_an_existing_branch_and_reports_creation_failure() {
        let home = PoolHome::new();
        let tree = home.root().join("work/R_1");
        let existing = FakeGit::new().on(show_ref(0));
        let note = cluster_ensure_branch(&home.ctx(&existing), &tree, "task/x", "main").unwrap().unwrap();
        assert!(note.0.starts_with("이미 있음 (") && note.1.is_none(), "{note:?}");
        assert!(!existing.did(&["branch"]));
        let failing = FakeGit::new().on(show_ref(1)).on(|args| {
            args.starts_with(&["branch"]).then(|| Ok(GitOutput { code: 128, stdout: String::new(), stderr: "hint: x\nfatal: cannot lock ref\n\n".into() }))
        });
        let refusal = cluster_ensure_branch(&home.ctx(&failing), &tree, "task/x", "main").unwrap().unwrap_err();
        assert!(refusal.starts_with("통합 브랜치 task/x 를 만들지 못했다(기점 main · "), "{refusal}");
        assert!(refusal.ends_with("): fatal: cannot lock ref. 아무것도 쓰지 않았다."), "{refusal}");
    }

    /// 한 저장소의 작업 폴더가 여럿이어도 브랜치는 한 번 본다. 저장소를 답하지 못한 폴더는 그 폴더에서 브랜치를 보고 까닭에 이름을 적는다.
    #[test]
    fn slots_of_one_repository_are_asked_once() {
        let home = PoolHome::new();
        home.seed(&[lease("work/R_1", "R", "t1", "leased"), lease("work/R_2", "R", "t1", "leased")]);
        for slot in ["work/R_1", "work/R_2"] {
            home.make_slot(slot);
        }
        let record = crate::ticket_store::cluster_record_path(&home.home, "C-x");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        std::fs::write(&record, "---\nid: C-x\ntickets: []\nbranch: task/x\nbase_branch: main\nstatus: open\n---\n").unwrap();
        // 폴더마다 (`--git-common-dir`, `show-ref`)의 종료 코드다. 저장소는 `same` 이면 하나다.
        let asked = |same: bool, second: (i32, i32)| {
            let (common, shown) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
            let git = FakeGit::new()
                .on(move |args| {
                    (args == ["rev-parse", "--git-common-dir"]).then(|| {
                        common.set(common.get() + 1);
                        let code = if common.get() == 2 { second.0 } else { 0 };
                        ok(code, &format!("/repos/{}\n", if same { 1 } else { common.get() }))
                    })
                })
                .on(move |args| {
                    args.starts_with(&["show-ref"]).then(|| {
                        shown.set(shown.get() + 1);
                        ok(if shown.get() > 2 { second.1 } else { 0 }, "")
                    })
                });
            let leases = crate::lease_store::read_lease_rows_once(&home.home).unwrap();
            let problem = cluster_binding_problem(&git, &home.home, &home.out, &leases, "C-x", None).unwrap();
            let count = git.calls.borrow().iter().filter(|call| call.args[0] == "show-ref").count();
            (problem, count)
        };
        assert_eq!(asked(true, (0, 0)), (None, 2));
        let (problem, count) = asked(false, (0, 0));
        assert!(problem.unwrap().contains("정확히 하나가 아니다 (2개)") && count == 4);
        // 둘째 폴더가 저장소를 답하지 못했다. 브랜치를 판정하지 못함, 둘 다 있음, 없음의 차례다.
        let second = display(&home.root().join("work/R_2"));
        assert_eq!(asked(true, (128, 128)).0, Some(format!("C-x의 제품 브랜치를 관측하지 못했다: {second}")));
        assert_eq!(asked(true, (128, 0)).0, Some(format!("C-x 제품 저장소 근거를 읽지 못했다: {second}")));
        assert_eq!(asked(true, (128, 1)).0, None);
    }
}
