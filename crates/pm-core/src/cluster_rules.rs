//! 묶음(클러스터) 식별자 규칙 (Python `domain/cluster_rules.py` 일부).

use crate::ticket_rules::py_dict_get;
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;

/// 묶음 기록 id 접두.
pub const CLUSTER_ID_PREFIX: &str = "C-";

/// `CLUSTER_STATUS_OPEN`.
pub const CLUSTER_STATUS_OPEN: &str = "open";
/// `CLUSTER_BUDGET_DEFAULT` — 고정 단계별 1회 예산(키 순서 그대로).
pub const CLUSTER_BUDGET_DEFAULT: [(&str, i64); 4] = [("architect", 1), ("developer_per_ticket", 1), ("code-reviewer", 1), ("fix", 1)];
/// `CLUSTER_RECORD_KEYS` — 묶음 기록 머리말의 키 선언 순서.
pub const CLUSTER_RECORD_KEYS: [&str; 7] = ["id", "tickets", "base_branch", "branch", "spike", "budget", "status"];

/// `cluster_id_for_name` — 사람이 준 이름 → 묶음 기록 id. 접두를 이미 쓴 입력은 그대로.
pub fn cluster_id_for_name(name: &str) -> String {
    let text = py_strip(name);
    if text.starts_with(CLUSTER_ID_PREFIX) { text.to_string() } else { format!("{CLUSTER_ID_PREFIX}{text}") }
}

/// `ticket_cluster` — 티켓이 속한 묶음 id. 필드가 없거나 비면 크기 1(`C-` + 티켓 ID).
///
/// 머리말이 매핑이 아닌 참 값이면 Python 은 `AttributeError` 로 끝난다. 이 함수도 그 자리에서 패닉한다.
pub fn ticket_cluster(tid: &str, fm: Option<&Value>) -> String {
    let value = match fm.filter(|fm| fm.truthy()) {
        Some(fm) => py_dict_get(fm, "cluster").filter(|v| v.truthy()).map(py_str).unwrap_or_default(),
        None => String::new(),
    };
    let value = py_strip(&value);
    if value.is_empty() { format!("{CLUSTER_ID_PREFIX}{tid}") } else { value.to_string() }
}

fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |text| Value::Str(text.to_string()))
}

/// `_new_cluster_fm(cluster, tickets, base_branch=, branch=, spike=)` — 새 묶음 기록 머리말.
pub fn new_cluster_fm(cluster: &str, tickets: &[String], base_branch: Option<&str>, branch: Option<&str>, spike: Option<&str>) -> Value {
    let key = |name: &str| Value::Str(name.to_string());
    let budget = CLUSTER_BUDGET_DEFAULT.iter().map(|(name, count)| (key(name), Value::Int(*count))).collect();
    Value::Map(vec![
        (key("id"), Value::Str(cluster_id_for_name(cluster))),
        (key("tickets"), Value::Seq(tickets.iter().map(|tid| Value::Str(tid.clone())).collect())),
        (key("base_branch"), optional(base_branch)),
        (key("branch"), optional(branch)),
        (key("spike"), optional(spike)),
        (key("budget"), Value::Map(budget)),
        (key("status"), Value::Str(CLUSTER_STATUS_OPEN.to_string())),
    ])
}
