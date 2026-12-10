//! 묶음 연결 확인과 발행 재료 (Python `app/cluster_binding.py` 의 `cluster_complete_binding_problem`, `cluster_binding_problem`,
//! `_cluster_branch_state`, 겹침 재료, `slot_material_repo`).
//!
//! 대여 기록은 명령 처음에 한 번 읽은 값(`LeaseRows`)을 받는다. Python 의 "대여 기록 읽을 수 없음" 갈래는 옮기지 않는다(T-1110,
//! 손상은 읽을 때 엔진 오류다). 브랜치 확인의 git 실행 실패도 엔진 오류다(`show-ref` 종료 코드 2 이상은 판정 못함 글).

use crate::areas_store::registered_repo_names;
use crate::fs::{is_absent, is_dir, FsError};
use crate::git::{GitRunner, BOARD_GIT_TIMEOUT};
use crate::lease_store::{repo_slot_state_counts, session_coordinates, LeaseRows};
use crate::out::Out;
use crate::paths::{display, drafts_dir, resolve_lenient, tickets_dir};
use crate::repo_coordinates::{canonicalize_path_notation, normalize_repo_path, RepoCoordError};
use crate::ticket_store::{
    all_clusters_strict, cluster_tickets, find_ticket_exact, load_cluster, load_ticket_soft, record_id, sorted_glob,
};
use pm_core::cluster_rules::cluster_id_for_name;
use pm_core::exit::EngineError;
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

/// 완료 호출이 티켓의 정확한 묶음에 연결되지 않은 이유(없으면 None). `cluster_close` 는 `--cluster-close` 값이다.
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
            "활성 cluster 멤버는 direct complete할 수 없다 — ticket_finish 묶음 종결의 exact 연결 {owner}가 필요하다"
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
            "{cluster}는 제품 브랜치에 연결되지 않은 묶음 기록이다. 기존 `board.py cluster new <ticket-group> --tickets <티켓들> --task <task>`(task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가)으로 명시적으로 다시 연결하라"
        )));
    }
    if let Some(tree) = tree {
        let both = cluster_branch_state(git, tree, &branch)? == Some(true) && cluster_branch_state(git, tree, &base)? == Some(true);
        return Ok((!both).then(|| {
            format!("{cluster}의 branch {branch} 또는 base_branch {base}를 제품 트리 {}에서 확인하지 못했다", display(tree))
        }));
    }
    let mut repositories: BTreeSet<String> = BTreeSet::new();
    for row in leases.dict_rows() {
        let slot = py_strip(&py_str_or_empty(row.get("slot"))).to_string();
        if slot.is_empty() {
            continue;
        }
        let folder = crate::paths::slot_path(home, &slot);
        if !exists(&folder.join(".git"))? {
            continue;
        }
        let (Some(branch_state), Some(base_state)) =
            (cluster_branch_state(git, &folder, &branch)?, cluster_branch_state(git, &folder, &base)?)
        else {
            return Ok(Some(format!("{cluster}의 제품 브랜치를 관측하지 못했다: {}", display(&folder))));
        };
        if branch_state && base_state {
            let output = git.run(&folder, &["rev-parse", "--git-common-dir"], &[], Some(BOARD_GIT_TIMEOUT))?;
            if output.code != 0 {
                return Ok(Some(format!("{cluster} 제품 저장소 근거를 읽지 못했다: {}", display(&folder))));
            }
            let common = resolve_lenient(&folder.join(py_strip(&output.stdout)))?;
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

/// `_publish_overlap_candidates(home, (tid,))` — 활성 세 상태와 draft 의 다른 티켓(이름 순, 못 읽으면 경고 뒤 건너뜀).
fn overlap_candidates(home: &Home, out: &Out, exclude: &str) -> Result<Vec<(String, Value)>, EngineError> {
    let mut dirs: Vec<std::path::PathBuf> = ACTIVE_STATUS_DIRS.iter().map(|status| tickets_dir(home).join(status)).collect();
    dirs.push(drafts_dir(home));
    let mut candidates = Vec::new();
    for dir in dirs {
        if !is_dir(&dir).map_err(EngineError::from)? {
            continue;
        }
        for path in sorted_glob(&dir, "*.md")? {
            let Some((fm, _)) = load_ticket_soft(home, &path, out) else { continue };
            let tid = stripped(&fm, "id");
            if tid.is_empty() || tid == exclude {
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
    for (other_id, other_fm) in overlap_candidates(home, out, tid)? {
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
