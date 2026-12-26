//! 묶음(클러스터) 식별자 규칙 (Python `domain/cluster_rules.py`).

use crate::exit::EngineError;
use crate::ticket_rules::is_valid_ticket_id;
use pm_pycompat::pyfmt::{py_repr_str, py_str, py_strip};
use pm_pycompat::pyyaml::Value;

/// 묶음 기록 id 접두.
pub const CLUSTER_ID_PREFIX: &str = "C-";

/// `CLUSTER_BRANCH_PREFIX` — 통합 브랜치 이름 접두.
pub const CLUSTER_BRANCH_PREFIX: &str = "task/";
/// `_CLUSTER_MEMBER_REJECT_STATUSES` — 묶음에 넣지 못하는 티켓 상태.
pub const CLUSTER_MEMBER_REJECT_STATUSES: [&str; 2] = ["done", "discarded"];
/// `_CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT` — 묶음 안 겹침 경로를 보이는 수.
pub const CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT: usize = 3;
/// `_CLUSTER_NAME_MAX` — 묶음 이름 글자 수 상한.
const CLUSTER_NAME_MAX: usize = 40;
/// git 브랜치 이름 금칙(`_CLUSTER_NAME_DOUBLE_DOT`, `_CLUSTER_NAME_LOCK_SUFFIX`, `_CLUSTER_NAME_DOT_SUFFIX`).
const CLUSTER_NAME_DOUBLE_DOT: &str = "..";
const CLUSTER_NAME_LOCK_SUFFIX: &str = ".lock";
const CLUSTER_NAME_DOT_SUFFIX: &str = ".";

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

/// `cluster_name_of` — 묶음 기록 id → 이름(앞뒤 공백을 떼고 접두 하나를 뗀다).
pub fn cluster_name_of(cluster: &str) -> &str {
    let text = py_strip(cluster);
    text.strip_prefix(CLUSTER_ID_PREFIX).unwrap_or(text)
}

/// `cluster_branch_name` — 통합 브랜치 이름 `task/<이름>`.
pub fn cluster_branch_name(cluster: &str) -> String {
    format!("{CLUSTER_BRANCH_PREFIX}{}", cluster_name_of(cluster))
}

/// `is_auto_cluster_id` — 이름 자리가 티켓 ID 면(발행이 만든 크기 1 묶음) 그 ID.
pub fn is_auto_cluster_id(cluster: &str) -> Option<&str> {
    let name = cluster_name_of(cluster);
    is_valid_ticket_id(name).then_some(name)
}

/// `_CLUSTER_NAME_RE`(`\A[A-Za-z0-9][A-Za-z0-9._-]*\Z`) 전체 일치.
fn is_cluster_name_form(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|first| first.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// 묶음 기록 id 의 꼴인가(접두와 이름).
pub fn is_valid_cluster_id(text: &str) -> bool {
    text.strip_prefix(CLUSTER_ID_PREFIX).is_some_and(is_cluster_name_form)
}

/// `_validate_cluster_name` — `cluster new <이름>` 입력의 거절 사유. 받으면 None.
pub fn validate_cluster_name(name: &str) -> Option<String> {
    let text = cluster_name_of(name);
    if text.is_empty() {
        return Some("클러스터 이름이 비었다".to_string());
    }
    if is_auto_cluster_id(text).is_some() {
        return Some(format!(
            "티켓 ID 모양의 이름은 예약이다: {} — 그 모양은 발행이 만드는 크기 1 묶음 기록의 자리다(사람이 선언하는 묶음은 다른 이름을 쓴다)",
            py_repr_str(text)
        ));
    }
    let length = text.chars().count();
    if length > CLUSTER_NAME_MAX {
        return Some(format!("클러스터 이름이 너무 길다({length}자 · 상한 {CLUSTER_NAME_MAX})"));
    }
    if !is_cluster_name_form(text) {
        return Some(format!(
            "클러스터 이름 형식 위반: {} — 영숫자로 시작하고 영숫자·`.`·`_`·`-` 만 쓴다(파일명과 git 브랜치 이름에 그대로 들어간다)",
            py_repr_str(text)
        ));
    }
    if text.contains(CLUSTER_NAME_DOUBLE_DOT) || text.ends_with(CLUSTER_NAME_LOCK_SUFFIX) || text.ends_with(CLUSTER_NAME_DOT_SUFFIX) {
        return Some(format!(
            "git 브랜치 이름 금칙: {} — `{}` 는 만들 수 없다(이중 점 · `{CLUSTER_NAME_LOCK_SUFFIX}` 끝 · 점 끝). 묶음 기록만 남고 통합 브랜치는 영원히 생기지 않으므로 첫 쓰기 앞에서 거부한다.",
            py_repr_str(text),
            cluster_branch_name(text)
        ));
    }
    None
}

/// `ticket_cluster` — 티켓이 속한 묶음 id. 필드가 없거나 비면 크기 1(`C-` + 티켓 ID). 머리말이 매핑이 아닌 참 값(목록·글
/// 등)이면 묶음을 정할 수 없어 `형식 오류` 다.
pub fn ticket_cluster(tid: &str, fm: Option<&Value>) -> Result<String, EngineError> {
    let value = match fm.filter(|fm| fm.truthy()) {
        Some(fm @ Value::Map(_)) => fm.get("cluster").filter(|v| v.truthy()).map(py_str).unwrap_or_default(),
        Some(other) => {
            return Err(EngineError::new("형식 오류", format!("{tid} 머리말이 매핑이 아니다 ({})", other.type_name())));
        }
        None => String::new(),
    };
    let value = py_strip(&value);
    Ok(if value.is_empty() { format!("{CLUSTER_ID_PREFIX}{tid}") } else { value.to_string() })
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Python `test_board_cluster.py::test_cluster_name_predicate_matches_git_refname_rules`(6사례).
    #[test]
    fn validate_cluster_name_refname_cases() {
        for (name, accepted) in [("foo..bar", false), ("foo.lock", false), ("foo.", false), ("foo.bar", true), ("a.lockx", true), ("foo.lock.bar", true)] {
            assert_eq!(validate_cluster_name(name).is_none(), accepted, "{name}");
        }
        assert!(validate_cluster_name("foo.lock").unwrap().contains("`task/foo.lock` 는 만들 수 없다"));
    }

    #[test]
    fn name_length_counts_characters() {
        assert!(validate_cluster_name(&"가".repeat(21)).unwrap().starts_with("클러스터 이름 형식 위반"));
        assert_eq!(validate_cluster_name(&"가".repeat(41)).unwrap(), "클러스터 이름이 너무 길다(41자 · 상한 40)");
        assert_eq!(cluster_name_of(" C-C-x "), "C-x");
        assert_eq!(is_auto_cluster_id("C-T-0001"), Some("T-0001"));
    }

    /// 참인 매핑 아닌 머리말은 패닉 없이 `형식 오류` 다. 거짓 값·없는 머리말은 크기 1 묶음, 매핑은 `cluster` 값이다.
    #[test]
    fn ticket_cluster_rejects_truthy_non_mapping_frontmatter() {
        let list = Value::Seq(vec![Value::Str("a".into())]);
        let error = ticket_cluster("T-0001", Some(&list)).unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("형식 오류", "T-0001 머리말이 매핑이 아니다 (list)"));
        let text = Value::Str("x".into());
        assert_eq!(ticket_cluster("T-0001", Some(&text)).unwrap_err().detail, "T-0001 머리말이 매핑이 아니다 (str)");
        assert_eq!(ticket_cluster("T-0001", Some(&Value::Null)).unwrap(), "C-T-0001");
        assert_eq!(ticket_cluster("T-0001", None).unwrap(), "C-T-0001");
        let mapping = Value::Map(vec![(Value::Str("cluster".into()), Value::Str(" C-demo ".into()))]);
        assert_eq!(ticket_cluster("T-0001", Some(&mapping)).unwrap(), "C-demo");
    }
}
