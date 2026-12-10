//! 위임 라운드 규칙 (Python `domain/delegate_rounds.py` 의 R4-01 몫): 되돌림 표시 이름, 묶음 고정 예산 수열과 거절 글,
//! developer 전체 회귀 기록 읽기.
//!
//! 라운드 사본 값 형과 상수(`TicketCopyPlan` 등)는 R4-08 이 옮긴다.

use crate::delegate_errors::DelegateError;
use crate::markdown_text::normalized_newlines;
use crate::review::{contract_placeholder_re, INTERNAL_REVIEW_ROLE};
use crate::round_form::{DEVELOPER_REGRESSION_COMMAND_PREFIX, DEVELOPER_REGRESSION_HEADING, DEVELOPER_REGRESSION_RESULT_PREFIX};
use crate::round_rules::Round;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::sync::OnceLock;

/// 증거 없는 예약을 지우는 통로(`ABANDON_ASSUME_DEAD_FLAG`).
pub const ABANDON_ASSUME_DEAD_FLAG: &str = "--assume-dead";
/// 재실행으로 대체된 라운드를 처분하는 통로(`ABANDON_SUPERSEDED_BY_FLAG`).
pub const ABANDON_SUPERSEDED_BY_FLAG: &str = "--superseded-by";
/// 폐기로 처분하는 통로(`ABANDON_DISCARD_REASON_FLAG`).
pub const ABANDON_DISCARD_REASON_FLAG: &str = "--discard-reason";

/// `CLUSTER_BUDGET_ROLE_SEQUENCE` — (역할, 예산 키). 기록 `budget` 4키가 이 수열의 길이를 말한다.
pub const CLUSTER_BUDGET_ROLE_SEQUENCE: [(&str, &str); 4] =
    [("architect", "architect"), ("developer", "developer_per_ticket"), (INTERNAL_REVIEW_ROLE, "code-reviewer"), ("developer", "fix")];
/// 예산 키마다 정확히 이 값이어야 한다(고정 수열).
const CLUSTER_BUDGET_FIXED_VALUE: i64 = 1;
/// 빈 수열 표시.
const EMPTY_SEQUENCE: &str = "(없음)";
const SEQUENCE_ARROW: &str = " → ";

/// `_CLUSTER_RECORD_ABSENT.format(cluster=)` — 묶음 기록이 없을 때의 정지 글.
pub fn cluster_record_absent(cluster: &str) -> String {
    format!(
        "묶음 기록이 없습니다: {cluster} — 고정 라운드 수열은 묶음 기록이 소유하고, 준비는 그 선언만 읽습니다(선언 없는 묶음은 판정 입력이 아니라 정지 사유입니다).\n  · `python3 .project_manager/tools/board.py cluster show {cluster}` 로 묶음 기록을 확인하고, 없으면 `board.py cluster new <ticket-group> --tickets <T-...> --task <task>`(task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가) 으로 선언하세요 — 통합 브랜치를 둘 코드 트리는 명시가 필수입니다."
    )
}

/// `_CLUSTER_BUDGET_UNDECLARED.format(cluster=, key=)`.
fn cluster_budget_undeclared(cluster: &str, key: &str) -> DelegateError {
    DelegateError::new(format!(
        "묶음 라운드 예산이 선언되지 않았습니다: {cluster} · 묶음 기록 `budget` 의 {key} 가 없거나 정수가 아닙니다\n  · 예산은 묶음 기록을 만들 때 박습니다(`cluster new` · 발행이 만드는 크기 1 묶음 기록도 같은 기본값) — 없는 값을 기본값으로 지어내지 않습니다.\n  · `python3 .project_manager/tools/board.py cluster show {cluster}` 로 확인하고 묶음 기록의 `budget` 4키를 채운 뒤 다시 실행하세요."
    ))
}

/// `cluster_round_sequence(budget, cluster=)` — 묶음 기록 `budget` 값(매핑)을 라운드 역할 수열로 편다. 매핑이 아니거나 키가
/// 없거나 정수(bool 제외)가 아니면 미선언 오류, 1 이 아니면 고정 예산 오류다.
pub fn cluster_round_sequence(budget: Option<&Value>, cluster: &str) -> Result<Vec<&'static str>, DelegateError> {
    let Some(budget @ Value::Map(_)) = budget else {
        return Err(cluster_budget_undeclared(cluster, EMPTY_SEQUENCE));
    };
    let mut sequence = Vec::with_capacity(CLUSTER_BUDGET_ROLE_SEQUENCE.len());
    for (role, key) in CLUSTER_BUDGET_ROLE_SEQUENCE {
        let Some(Value::Int(value)) = budget.get(key) else {
            return Err(cluster_budget_undeclared(cluster, key));
        };
        if *value != CLUSTER_BUDGET_FIXED_VALUE {
            return Err(DelegateError::new(format!("묶음 고정 라운드 예산은 {key}=1이어야 합니다: {cluster} · got={value}")));
        }
        sequence.push(role);
    }
    Ok(sequence)
}

/// `_cluster_budget_refusal` — 이 티켓에 그 역할 라운드를 더 예약할 수 있는가. 거절 글 또는 None. 수열 밖 역할의 라운드는
/// 주기 자리를 먹지 않고, 같은 순번은 들어온 순서(안정 정렬)다.
pub fn cluster_budget_refusal<S: AsRef<str>>(cluster: &str, ticket: &str, role: &str, existing: &[Round], sequence: &[S]) -> Option<String> {
    let roles: Vec<&str> = sequence.iter().map(AsRef::as_ref).collect();
    let mut ordered: Vec<&Round> = existing.iter().collect();
    ordered.sort_by_key(|round| round.ordinal);
    let cycle: Vec<&str> = ordered.iter().map(|round| round.role.as_str()).filter(|name| roles.contains(name)).collect();
    let rendered = if cycle.is_empty() { EMPTY_SEQUENCE.to_string() } else { cycle.join(SEQUENCE_ARROW) };
    if cycle.len() >= roles.len() {
        return Some(format!(
            "묶음 고정 라운드 종료 — {cluster} · {ticket} role={role} · 라운드 {count}건(예산 {limit}건)\n  고정 수열: {rendered}\n  · fix가 마지막 사람 라운드입니다. 티켓을 완료하지 못하면 추가 라운드 없이 정지·보고합니다.",
            count = cycle.len(),
            limit = roles.len(),
        ));
    }
    let expected = roles[cycle.len()];
    (role != expected).then(|| {
        format!(
            "묶음 라운드 순서 밖 역할 — {cluster} · {ticket} 다음 라운드는 {expected} 인데 {role} 을 요청했습니다\n  고정 수열: {rendered}\n  · 순번이 곧 단계입니다 — 단계를 건너뛰거나 되돌리는 경로는 없습니다."
        )
    })
}

/// developer 가 직접 실행해 라운드에 남긴 전체 회귀 기록(`DeveloperRegressionRecord`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeveloperRegressionRecord {
    pub command: String,
    pub result: String,
}

/// `_DEVELOPER_REGRESSION_GREEN_RE` — `rc=0` 관측. `\s` 는 regex crate 의 표(공통 규칙).
fn developer_regression_green_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|[ ·])rc\s*=\s*0(?:$|[ ·])").expect("회귀 green 정규식"))
}

const SECTION_HEADING_PREFIX: &str = "## ";
const COMMAND_CLOSE: char = '`';

/// `parse_developer_regression_record` — 라운드 글의 `## 회귀` 절에서 커맨드·결과 두 행을 읽는다.
pub fn parse_developer_regression_record(text: &str) -> Result<DeveloperRegressionRecord, DelegateError> {
    let normalized = normalized_newlines(text);
    let lines = py_splitlines(&normalized, false);
    let headings: Vec<usize> = (0..lines.len()).filter(|index| lines[*index] == DEVELOPER_REGRESSION_HEADING).collect();
    let [start] = headings.as_slice() else {
        return Err(DelegateError::new("developer 전체 회귀 기록은 `## 회귀` 절 정확히 1개여야 합니다"));
    };
    let section_end = (start + 1..lines.len()).find(|index| lines[*index].starts_with(SECTION_HEADING_PREFIX)).unwrap_or(lines.len());
    let section: Vec<&str> = lines[start + 1..section_end].iter().copied().filter(|line| !py_strip(line).is_empty()).collect();
    let [command_line, result_line] = section.as_slice() else {
        return Err(DelegateError::new("developer 전체 회귀 기록은 커맨드·결과 두 행이어야 합니다"));
    };
    let command = match command_line.strip_prefix(DEVELOPER_REGRESSION_COMMAND_PREFIX) {
        Some(rest) if command_line.ends_with(COMMAND_CLOSE) => rest.strip_suffix(COMMAND_CLOSE).unwrap_or(rest),
        _ => return Err(DelegateError::new("developer 전체 회귀 커맨드 기록 형식이 올바르지 않습니다")),
    };
    let Some(result) = result_line.strip_prefix(DEVELOPER_REGRESSION_RESULT_PREFIX) else {
        return Err(DelegateError::new("developer 전체 회귀 결과 기록 형식이 올바르지 않습니다"));
    };
    let (command, result) = (py_strip(command), py_strip(result));
    if result.is_empty() || contract_placeholder_re().is_match(result) {
        return Err(DelegateError::new("developer 전체 회귀 결과를 placeholder가 아닌 실값으로 기록해야 합니다"));
    }
    if !developer_regression_green_re().is_match(result) {
        return Err(DelegateError::new("developer 전체 회귀 결과가 green이 아닙니다 — `rc=0` 관측을 기록해야 합니다"));
    }
    Ok(DeveloperRegressionRecord { command: command.to_string(), result: result.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_rules::{new_cluster_fm, CLUSTER_BUDGET_DEFAULT};
    use pm_pycompat::pyyaml::safe_load;

    fn budget(text: &str) -> Result<Vec<&'static str>, DelegateError> {
        let doc = safe_load(text).expect("YAML");
        cluster_round_sequence(doc.get("budget"), "C-x")
    }

    fn with_budget(pairs: &[(&str, &str)]) -> String {
        let body: Vec<String> = CLUSTER_BUDGET_DEFAULT
            .iter()
            .map(|(key, value)| match pairs.iter().find(|(name, _)| name == key) {
                Some((_, text)) => format!("{key}: {text}"),
                None => format!("{key}: {value}"),
            })
            .collect();
        format!("budget: {{{}}}", body.join(", "))
    }

    fn round(ordinal: u64, role: &str) -> Round {
        Round { ordinal, role: role.to_string(), file_name: format!("{ordinal:02}-{role}.md"), text: String::new(), pending: false }
    }

    /// Python `test_round_budget.py::test_budget_values_expand_into_the_role_sequence` 앞 절.
    #[test]
    fn budget_default_expands_to_fixed_cycle() {
        let record = new_cluster_fm("C-x", &["T-1".to_string()], None, None, None);
        assert_eq!(cluster_round_sequence(record.get("budget"), "C-x").unwrap(), ["architect", "developer", "code-reviewer", "developer"]);
        // 모르는 키는 수열에 들지 않는다.
        assert_eq!(budget(&with_budget(&[]).replace('}', ", extra: 3}")).unwrap().len(), 4);
    }

    /// Python `test_budget_values_expand_into_the_role_sequence` 뒤 절(2, 0, -1)과 bool `true` 를 정수로 받지 않음.
    #[test]
    fn budget_value_other_than_one_is_rejected() {
        for (key, value) in [("developer_per_ticket", "2"), ("architect", "0"), ("fix", "-1")] {
            let error = budget(&with_budget(&[(key, value)])).unwrap_err().to_string();
            assert_eq!(error, format!("묶음 고정 라운드 예산은 {key}=1이어야 합니다: C-x · got={value}"));
        }
        let error = budget(&with_budget(&[("developer_per_ticket", "true")])).unwrap_err().to_string();
        assert!(error.starts_with("묶음 라운드 예산이 선언되지 않았습니다: C-x · 묶음 기록 `budget` 의 developer_per_ticket 가 없거나"), "{error}");
    }

    /// Python `test_round_budget.py::test_an_undeclared_budget_value_stops_the_judgment`(3사례).
    #[test]
    fn undeclared_budget_names_key_and_show_command() {
        let without_fix = with_budget(&[]).replace(", fix: 1", "");
        for (text, key) in [("x: 1", "(없음)"), (with_budget(&[("architect", "많이")]).as_str(), "architect"), (without_fix.as_str(), "fix")] {
            let error = budget(text).unwrap_err().to_string();
            assert!(error.contains("예산이 선언되지 않았습니다") && error.contains(&format!("`budget` 의 {key} 가 없거나")), "{error}");
            assert!(error.contains("cluster show C-x"), "{error}");
        }
    }

    /// Python `test_round_budget.py::test_an_all_zero_budget_is_invalid`.
    #[test]
    fn all_zero_budget_is_invalid() {
        let zero = with_budget(&[("architect", "0"), ("developer_per_ticket", "0"), ("code-reviewer", "0"), ("fix", "0")]);
        assert_eq!(budget(&zero).unwrap_err().to_string(), "묶음 고정 라운드 예산은 architect=1이어야 합니다: C-x · got=0");
    }

    /// D6: Python 은 `i64` 를 넘는 정수를 읽고 "got=…" 오류를 낸다. Rust 는 묶음 기록 YAML 읽기에서 멈춘다(이 함수에 오지 않음).
    #[test]
    fn budget_beyond_i64_stops_at_yaml_read() {
        let error = safe_load(&with_budget(&[("fix", "1000000000000000000000000000000")])).unwrap_err();
        assert_eq!(error.kind, "ConstructorError");
    }

    #[test]
    fn refusal_follows_order_and_ends_after_fix() {
        let sequence = ["architect", "developer", "code-reviewer", "developer"];
        assert_eq!(cluster_budget_refusal("C-x", "T-1", "architect", &[], &sequence), None);
        let order = cluster_budget_refusal("C-x", "T-1", "developer", &[], &sequence).unwrap();
        assert!(order.starts_with("묶음 라운드 순서 밖 역할 — C-x · T-1 다음 라운드는 architect 인데 developer 을 요청했습니다\n  고정 수열: (없음)"));
        let full = [round(1, "architect"), round(2, "developer"), round(3, "code-reviewer"), round(4, "developer")];
        let over = cluster_budget_refusal("C-x", "T-1", "developer", &full, &sequence).unwrap();
        assert!(over.contains("라운드 4건(예산 4건)\n  고정 수열: architect → developer → code-reviewer → developer"), "{over}");
        // 수열 밖 역할은 자리를 먹지 않는다.
        assert_eq!(cluster_budget_refusal("C-x", "T-1", "developer", &[round(1, "architect"), round(2, "additional-reviewer")], &sequence), None);
    }

    /// Python `test_round_budget.py::test_developer_regression_record_rejects_wrong_command_and_red_result`.
    #[test]
    fn regression_record_keeps_command_and_rejects_red() {
        let form = |result: &str| format!("## 회귀\n- 커맨드: `python3 -m pytest -q`\n- 결과: {result}\n");
        let record = parse_developer_regression_record(&form("rc=0 · 10 passed")).unwrap();
        // 커맨드는 적힌 그대로 돌려주고, 적용 명령과의 대조는 부르는 쪽이 한다.
        assert_eq!(record, DeveloperRegressionRecord { command: "python3 -m pytest -q".into(), result: "rc=0 · 10 passed".into() });
        assert_ne!(record.command, "python3 -m pytest tests/ -q -n auto");
        for red in ["rc=1 · 1 failed", "xrc=0", "rc=00"] {
            assert_eq!(
                parse_developer_regression_record(&form(red)).unwrap_err().to_string(),
                "developer 전체 회귀 결과가 green이 아닙니다 — `rc=0` 관측을 기록해야 합니다",
                "{red}"
            );
        }
        assert_eq!(
            parse_developer_regression_record("## 회귀\n- 커맨드: a\n- 결과: rc=0\n").unwrap_err().to_string(),
            "developer 전체 회귀 커맨드 기록 형식이 올바르지 않습니다"
        );
        // 커맨드 줄이 접두뿐이면 빈 명령이다(Python 의 `[len:-1]` 가 빈 글).
        assert_eq!(parse_developer_regression_record("## 회귀\n- 커맨드: `\n- 결과: rc=0\n").unwrap().command, "");
    }
}
