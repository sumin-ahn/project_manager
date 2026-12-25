//! idea 명령의 글 (Python `cli/board_ticket.py` 의 `cmd_idea_list` 줄·`_IDEA_TRANSITION_VERB`).

/// idea 목록 줄의 제목 자르기·채우기 폭(글자 단위).
pub const IDEA_TITLE_WIDTH: usize = 60;
/// idea 가 없을 때의 줄.
pub const NO_IDEAS_LINE: &str = "(no ideas)";

/// 새 idea 의 본문.
pub fn idea_body(iid: &str, title: &str, text: &str) -> String {
    format!("# Idea-{iid} — {title}\n\n{text}\n")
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
        assert_eq!(idea_body("0001", "{iid}", "글\n둘"), "# Idea-0001 — {iid}\n\n글\n둘\n");
    }
}
