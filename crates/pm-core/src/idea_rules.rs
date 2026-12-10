//! idea 명령의 글 (Python `cli/board_ticket.py` 의 `_IDEA_BODY_TEMPLATE`·`cmd_idea_list` 줄·`_IDEA_TRANSITION_VERB`).

/// idea 목록 줄의 제목 자르기·채우기 폭(글자 단위).
pub const IDEA_TITLE_WIDTH: usize = 60;
/// idea 가 없을 때의 줄.
pub const NO_IDEAS_LINE: &str = "(no ideas)";

/// `_IDEA_BODY_TEMPLATE.format(iid=, title=)` — 새 idea 본문 양식.
pub fn idea_body(iid: &str, title: &str) -> String {
    format!(
        "# Idea-{iid} — {title}

## 한 줄 요약

<무엇을 / 왜 끌리는가 1~2 문장>

## 동기

- <왜 이 idea 에 끌리는가>

## 가능한 구현 형태 (high-level)

- <high-level 구현 방향 — 어느 모듈/계층에, 어떤 형태로>

## 위험 / 고민거리

- <검토할 위험>

## 열린 질문

- [ ] <답이 필요한 질문>

## 다음 행동

- promote 기준 / kill 기준 / 어떻게 익힐지

## 관련 링크

- [[xxxxx]]
"
    )
}

/// `cmd_idea_list` 의 줄 — `  [{상태:8}] {ID:6} {제목 60자:60}  {태그}`. 자르기·채우기는 글자 단위다.
pub fn idea_list_line(status: &str, iid: &str, title: &str, tags: &str) -> String {
    let title: String = title.chars().take(IDEA_TITLE_WIDTH).collect();
    format!("  [{status:<8}] {iid:<6} {title:<IDEA_TITLE_WIDTH$}  {tags}")
}

/// `_IDEA_TRANSITION_VERB` — 옮길 상태의 동사.
pub fn transition_verb(dst_status: &str) -> &'static str {
    match dst_status {
        "promoted" => "promote",
        "killed" => "kill",
        other => unreachable!("idea 가 옮길 수 없는 상태: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_line_cuts_and_pads_by_characters() {
        let title = "가".repeat(61);
        let line = idea_list_line("open", "0001", &title, "x");
        assert_eq!(line, format!("  [open    ] 0001   {}  x", "가".repeat(60)));
        assert_eq!(idea_list_line("killed", "0002", "t", ""), format!("  [killed  ] 0002   t{}  ", " ".repeat(59)));
        assert!(idea_body("0001", "{iid}").starts_with("# Idea-0001 — {iid}\n\n## 한 줄 요약"));
    }
}
