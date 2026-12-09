//! 묶음(클러스터) 식별자 규칙 (Python `domain/cluster_rules.py` 일부).

use crate::ticket_rules::py_dict_get;
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;

/// 묶음 기록 id 접두.
pub const CLUSTER_ID_PREFIX: &str = "C-";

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
