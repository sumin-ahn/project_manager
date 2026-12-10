//! complete 의 묶음 연결 확인 (Python `app/cluster_binding.cluster_complete_binding_problem`).

use crate::out::Out;
use crate::ticket_store::{all_clusters_strict, cluster_tickets, find_ticket_exact, load_ticket_soft, record_id};
use pm_core::cluster_rules::cluster_id_for_name;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_pycompat::pyfmt::{py_repr_str_list, py_str, py_strip};
use pm_pycompat::pyyaml::Value;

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
