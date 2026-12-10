//! 추가 리뷰 입력 고르기 (Python `domain/reviewer_prompt.py`): 리뷰 프롬프트에 싣는 명세 본문과 빈 양식 developer 라운드 경고.

use crate::round_rules::{render_rounds_for_show, round_filename, Round, RoundsError};
use std::collections::BTreeMap;

/// `TicketBodySelection` — 명세와 고른 라운드를 이은 글, 생략한 산출 라운드 수.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketBodySelection {
    pub text: String,
    pub omitted_rounds: usize,
}

/// `_select_ticket_body_for_review(body, rounds)` — 명세 전문 + 역할별 마지막 산출 라운드(순번 순). 빈 양식 그대로인 라운드는 세지도
/// 싣지도 않는다. 라운드가 없으면 명세 그대로다. 실을 라운드 이름을 만들 수 없으면(순번 0, 역할 아님) `RoundsError` 다.
pub fn select_ticket_body_for_review(body: &str, rounds: &[Round]) -> Result<TicketBodySelection, RoundsError> {
    let landed: Vec<&Round> = rounds.iter().filter(|item| !item.pending).collect();
    let mut last_by_role: BTreeMap<&str, u64> = BTreeMap::new();
    for item in &landed {
        let last = last_by_role.entry(item.role.as_str()).or_insert(0);
        *last = (*last).max(item.ordinal);
    }
    let mut selected: Vec<Round> =
        landed.iter().filter(|item| last_by_role.get(item.role.as_str()) == Some(&item.ordinal)).map(|item| (*item).clone()).collect();
    selected.sort_by_key(|item| item.ordinal);
    let omitted = landed.len() - selected.len();
    if selected.is_empty() && omitted == 0 {
        return Ok(TicketBodySelection { text: body.to_string(), omitted_rounds: 0 });
    }
    let mut text = if body.ends_with('\n') { body.to_string() } else { format!("{body}\n") };
    if omitted > 0 {
        text.push_str(&format!("\n(생략한 라운드 {omitted}개 — 역할별 마지막 산출만 싣습니다)\n"));
    }
    if !selected.is_empty() {
        // 구분선 이름 검사는 그리는 차례((순번, 역할))로 한다(Python `render_rounds_for_show` 의 `_round_stem`).
        let mut ordered: Vec<&Round> = selected.iter().collect();
        ordered.sort_by(|a, b| (a.ordinal, &a.role).cmp(&(b.ordinal, &b.role)));
        for item in ordered {
            round_filename(item.ordinal, &item.role)?;
        }
        text.push('\n');
        text.push_str(&render_rounds_for_show(&selected));
    }
    Ok(TicketBodySelection { text, omitted_rounds: omitted })
}

/// `_SPAWN_EMPTY_FORM_DEVELOPER_ROUND_WARNING` — 추가 리뷰어가 빈 양식 developer 라운드 위에서 스폰될 때의 경고.
pub fn spawn_empty_form_developer_round_warning(ticket: &str, name: &str, latest: &str) -> String {
    format!(
        "경고: 추가 리뷰어가 {ticket} 의 산출 없는 developer 라운드 위에서 스폰됩니다 — {name} 이 빈 양식 그대로입니다. 이번 프롬프트에 실리는 developer 산출 라운드: {latest}."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(ordinal: u64, role: &str, text: &str, pending: bool) -> Round {
        Round { ordinal, role: role.into(), file_name: format!("{ordinal:02}-{role}.md"), text: text.into(), pending }
    }

    /// 역할별 마지막 산출만 싣고 앞 산출 수를 세며, 빈 양식 그대로인 라운드는 세지도 싣지도 않는다. 라운드가 없으면 명세 그대로다.
    #[test]
    fn selection_keeps_the_last_output_per_role_and_counts_the_rest() {
        let rounds = [
            round(1, "developer", "a\n", false),
            round(2, "code-reviewer", "b", false),
            round(3, "developer", "c\n", false),
            round(4, "developer", "d\n", true),
        ];
        let selection = select_ticket_body_for_review("명세", &rounds).unwrap();
        assert_eq!(selection.omitted_rounds, 1);
        assert_eq!(
            selection.text,
            "명세\n\n(생략한 라운드 1개 — 역할별 마지막 산출만 싣습니다)\n\n--- 02-code-reviewer ---\nb\n\n--- 03-developer ---\nc\n"
        );
        assert_eq!(
            select_ticket_body_for_review("명세", &[round(1, "developer", "a\n", true)]).unwrap(),
            TicketBodySelection { text: "명세".into(), omitted_rounds: 0 }
        );
        assert_eq!(
            select_ticket_body_for_review("명세\n", &[round(0, "researcher", "z", false)]).unwrap_err().0,
            "라운드 순번은 1 이상의 정수여야 한다: 0"
        );
    }
}
