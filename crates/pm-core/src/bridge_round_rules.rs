//! 1.x 이전의 티켓과 라운드 규칙: 1.x 의 빈 양식 가리기, 열린 티켓과 묶음의 머리말 고치기, 제출 기록을 더할 라운드 고르기, 상태 문서의 결정 표 읽기.
//! v2.1.0 에서 다리와 함께 지운다.

use crate::review::{refused_marker_present, render_pm_review_verify_skeleton};
use crate::round_form::{dev_round_form_verify_rows, form_lines, text_is_pending, JsonDepthExceeded};
use crate::session_rules::{submit_records, with_submit_record, without_engine_lines, SubmitRecord};
use crate::ticket_rules::parse_ticket_text;
use pm_pycompat::pyyaml::Value;

/// 1.x 라운드에 더하는 제출 기록의 판.
const V1_ROUND_PM: &str = "1.11";
/// 1.x 의 설계 빈 양식. 시험 계약 블록이 있었다.
const V1_ARCHITECT_FORM: &str = "## 경계 실측\n- <>\n## 불변식\n- <>\n## 표면 상한\n- <>\n## 테스트 전략\n- <>\n```pm-architect-tests-v1\n\
    {\"version\":1,\"tests\":[{\"id\":\"AT-001\",\"target\":\"<>\",\"command\":\"<>\",\"expected\":\"<>\",\"negative\":\"<>\"}]}\n```\n검토 판정: <>\n";
/// 1.x 의 구현 빈 양식. `## 회귀` 세 줄은 저장소에 검증 명령이 있을 때만 있었다.
const V1_DEVELOPER_FORM: &str = "## 변경 파일\n- `<>`: <>\n## 신규 테스트\n- 추가한 테스트: <>\n## DoD evidence\n- <>: <>\n## 민감도\n- <>\n";
const V1_REGRESSION_HEADING: &str = "## 회귀";
const V1_REGRESSION_COMMAND: &str = "- 커맨드: `";
const V1_REGRESSION_RESULT: &str = "- 결과: <>";

/// 라운드가 지금의 양식이나 1.x 의 양식 그대로 비어 있는가.
pub fn is_blank_round(role: &str, text: &str) -> Result<bool, JsonDepthExceeded> {
    if text_is_pending(role, text)? {
        return Ok(true);
    }
    let Some((_header, body)) = text.split_once('\n').filter(|_| !refused_marker_present(text)) else { return Ok(false) };
    let mut lines = form_lines(without_engine_lines(body));
    let form = match role {
        "architect" => V1_ARCHITECT_FORM.to_string(),
        "developer" => {
            if let Some(at) = lines.iter().position(|line| line == V1_REGRESSION_HEADING) {
                if lines.get(at + 1).is_some_and(|line| line.starts_with(V1_REGRESSION_COMMAND)) && lines.get(at + 2).is_some_and(|line| line == V1_REGRESSION_RESULT) {
                    lines.drain(at..at + 3);
                }
            }
            let Some(rows) = dev_round_form_verify_rows(body)? else { return Ok(false) };
            let verify = if rows.is_empty() { String::new() } else { render_pm_review_verify_skeleton(&rows) };
            format!("{V1_DEVELOPER_FORM}{verify}")
        }
        _ => return Ok(false),
    };
    Ok(lines == form_lines(&form))
}

/// 한 티켓의 라운드 하나. 차례는 순번이다.
pub struct V1Round<'a> {
    pub role: &'a str,
    pub text: &'a str,
    /// 이 PC 의 세션이 맡아 쓰는 라운드인가.
    pub held: bool,
}

/// 라운드마다 제출 기록을 더한 글. 더하지 않는 라운드는 None 이다. 끝나지 않은 티켓(`live`)의 마지막 산출이 구현이면 그 라운드에는 더하지 않는다. 이어
/// 맡은 Developer 가 확인하고, 커밋하지 않은 변경까지 함께 낸다.
pub fn with_v1_submissions(rounds: &[V1Round], live: bool, at: &str) -> Result<Vec<Option<String>>, JsonDepthExceeded> {
    let mut open = Vec::new();
    for round in rounds {
        open.push(!refused_marker_present(round.text) && !is_blank_round(round.role, round.text)?);
    }
    let last = (0..rounds.len()).rev().find(|index| open[*index] && rounds[*index].role != "researcher");
    Ok(rounds
        .iter()
        .enumerate()
        .map(|(index, round)| {
            let unfinished = live && last == Some(index) && round.role == "developer";
            let marked = !submit_records(round.text).is_empty() || without_engine_lines(round.text) != round.text.trim_end();
            (open[index] && !unfinished && !round.held && !marked).then(|| with_submit_record(round.text, &v1_submission(round.role, at)))
        })
        .collect())
}

fn v1_submission(role: &str, at: &str) -> SubmitRecord {
    SubmitRecord {
        submitted: at.to_string(),
        by: role.to_string(),
        harness: String::new(),
        model: None,
        commits: Vec::new(),
        tests: Vec::new(),
        pm: V1_ROUND_PM.to_string(),
        extra: Vec::new(),
    }
}

// ── 머리말 ──

/// 열린 티켓의 머리말에서 바꿀 칸.
pub fn v1_ticket_changes(frontmatter: &Value) -> Vec<(&'static str, Option<&'static str>)> {
    let mut changes = Vec::new();
    if frontmatter.get("design").and_then(text_of) == Some("done") {
        changes.push(("design", Some("n/a")));
    }
    if frontmatter.get("tier").is_none_or(|tier| !tier.truthy()) {
        changes.push(("tier", Some("normal")));
    }
    changes
}

fn text_of(value: &Value) -> Option<&str> {
    if let Value::Str(text) = value { Some(text) } else { None }
}

/// 머리말의 칸만 바꾼 글(`None` 은 그 칸을 지움). 다른 줄은 주석까지 그대로다. 바꾼 글을 다시 읽어 뜻이 다르면 `Err` 다. 부르는 쪽이 그 파일을 두고 알린다.
pub fn edit_frontmatter(text: &str, changes: &[(&str, Option<&str>)]) -> Result<String, String> {
    let (Value::Map(mut wanted), body) = parse_ticket_text(text, "").map_err(|error| error.to_string())? else {
        return Err("머리말이 매핑이 아니다".to_string());
    };
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    for (key, value) in changes {
        let end = 1 + lines[1..].iter().position(|line| line.trim_end_matches('\r') == "---").ok_or("머리말의 끝이 없다")?;
        let tail = if lines[0].ends_with('\r') { "\r" } else { "" };
        let at = lines[1..end].iter().position(|line| line.strip_prefix(key).is_some_and(|rest| rest.starts_with(':'))).map(|at| at + 1);
        let name = Value::Str(key.to_string());
        match (at, value) {
            (Some(at), Some(value)) => {
                let note = lines[at].find(" #").map(|from| lines[at][from..].trim_end().to_string()).unwrap_or_default();
                lines[at] = format!("{key}: {value}{note}{tail}");
            }
            (Some(at), None) => {
                let more = lines[at + 1..end].iter().take_while(|line| line.starts_with([' ', '\t'])).count();
                lines.drain(at..=at + more);
            }
            (None, Some(value)) => lines.insert(end, format!("{key}: {value}{tail}")),
            (None, None) => {}
        }
        let old = wanted.iter().position(|(known, _)| *known == name);
        match (old, value) {
            (Some(old), Some(value)) => wanted[old].1 = Value::Str(value.to_string()),
            (Some(old), None) => drop(wanted.remove(old)),
            (None, Some(value)) => wanted.push((name, Value::Str(value.to_string()))),
            (None, None) => {}
        }
    }
    let edited = lines.join("\n");
    match parse_ticket_text(&edited, "") {
        Ok(read) if read == (Value::Map(wanted), body) => Ok(edited),
        _ => Err("머리말의 줄을 가려 고칠 수 없다".to_string()),
    }
}

// ── 상태 문서 ──

const DECISIONS_HEADING: &str = "## 진행 중인 의사결정";
const EXAMPLE_HEAD: &str = "(예시)";
const ESCAPED_PIPE: &str = "\u{0}";

/// 1.x 상태 문서의 결정 표에서 읽은 행의 글(`<항목>: <상태>`). 머리 행, 구분선, 틀의 예시 행, 빈 행은 뺀다.
pub fn v1_state_decisions(text: &str) -> Vec<String> {
    let lines = text.lines().map(str::trim).skip_while(|line| *line != DECISIONS_HEADING).skip(1).take_while(|line| !line.starts_with("## "));
    let rows = lines.filter_map(|line| line.strip_prefix('|')).map(|line| {
        // 칸 안의 `\|` 는 나누지 않는다.
        let line = line.replace("\\|", ESCAPED_PIPE);
        line.split('|').map(|cell| cell.trim().replace(ESCAPED_PIPE, "|")).filter(|cell| !cell.is_empty()).collect::<Vec<String>>()
    });
    let rows = rows.filter(|cells| !cells.is_empty() && !cells.iter().all(|cell| cell.trim_matches([':', '-', ' ']).is_empty()));
    rows.filter(|cells| cells[0] != "항목" && !cells[0].starts_with(EXAMPLE_HEAD)).map(|cells| cells.join(": ")).collect()
}

#[cfg(test)]
mod tests {
    //! 양식과 상태 문서는 1.11 의 코드가 만든 글이다(`fixtures/bridge_v111/rounds`).
    use super::*;

    macro_rules! v1 {
        ($name:literal) => {
            include_str!(concat!("../../pm-cli/tests/fixtures/bridge_v111/rounds/", $name))
        };
    }

    const FORMS: [(&str, &str); 7] = [
        ("architect", v1!("architect.md")),
        ("developer", v1!("developer.md")),
        ("developer", v1!("developer-cmd.md")),
        ("developer", v1!("developer-fix.md")),
        ("researcher", v1!("researcher.md")),
        ("code-reviewer", v1!("code-reviewer.md")),
        ("additional-reviewer", v1!("additional-reviewer.md")),
    ];

    /// 1.11 이 준비만 한 라운드는 역할마다 빈 것이고, 한 줄이라도 쓰면 산출이다. 버린 라운드는 빈 것이 아니다.
    #[test]
    fn v1_forms_are_blank_until_written() {
        for (role, form) in FORMS {
            assert_eq!(is_blank_round(role, form), Ok(true), "{role}\n{form}");
            assert_eq!(is_blank_round(role, &form.replace('\n', "\r\n")), Ok(true), "{role} CRLF");
            assert_eq!(is_blank_round(role, &format!("{form}\n한 일\n")), Ok(false), "{role}");
        }
        let half = v1!("developer.md").replace("- 추가한 테스트: <N개 · 파일/케이스>", "- 추가한 테스트: 3개");
        assert_eq!(is_blank_round("developer", &half), Ok(false));
        assert_eq!(is_blank_round("developer", &v1!("developer-cmd.md").replace("- 결과: <rc=0 · 실행 결과 요약>", "- 결과: rc=0")), Ok(false));
        assert_eq!(is_blank_round("architect", v1!("refused.md")), Ok(false));
    }

    fn marked(rounds: &[(&str, &str)], live: bool) -> Vec<bool> {
        let rounds: Vec<V1Round> = rounds.iter().map(|(role, text)| V1Round { role, text, held: false }).collect();
        with_v1_submissions(&rounds, live, "2026-12-27T10:00:00+09:00").unwrap().into_iter().map(|text| text.is_some()).collect()
    }

    #[test]
    fn collected_rounds_get_one_record() {
        let written = "## 설계 (architect · 2026-12-20)\n\n- 봤다\n";
        let rounds = [V1Round { role: "architect", text: written, held: false }];
        let once = with_v1_submissions(&rounds, true, "2026-12-27T10:00:00+09:00").unwrap().remove(0).unwrap();
        let line = r#"<!-- pm {"submitted": "2026-12-27T10:00:00+09:00", "by": "architect", "harness": "", "model": null, "commits": [], "tests": [], "pm": "1.11"} -->"#;
        assert_eq!(once, format!("{written}\n{line}\n"));
        assert_eq!(marked(&[("architect", &once)], true), [false], "두 번 더하지 않는다");
        assert!(with_v1_submissions(&[V1Round { role: "architect", text: written, held: true }], true, "x").unwrap()[0].is_none(), "쓰는 중인 라운드");

        // 마지막 산출이 구현이면 이어 맡은 Developer 가 낸다. 조사와 빈 라운드는 마지막으로 치지 않는다. 끝난 티켓에는 모두 더한다.
        let (blank, refused) = (v1!("code-reviewer.md"), v1!("refused.md"));
        let rounds = [("architect", written), ("developer", written), ("researcher", written), ("code-reviewer", blank)];
        assert_eq!(marked(&rounds, true), [true, false, true, false]);
        assert_eq!(marked(&rounds, false), [true, true, true, false]);
        assert_eq!(marked(&[("developer", written), ("code-reviewer", written), ("architect", refused)], true), [true, true, false]);
        assert_eq!(marked(&[("developer", written), ("additional-reviewer", written)], true), [true, true]);
    }

    #[test]
    fn headers_change_only_the_named_lines() {
        let text = "---\r\nid: T-0001\r\n# 사람의 주석\r\ndesign: done  # 끝남\r\ntier:\r\ntags: [\"a: b\"]\r\n---\r\n본문 ---\r\n";
        let (frontmatter, _) = parse_ticket_text(text, "").unwrap();
        let changes = v1_ticket_changes(&frontmatter);
        assert_eq!(changes, [("design", Some("n/a")), ("tier", Some("normal"))]);
        let edited = edit_frontmatter(text, &changes).unwrap();
        assert_eq!(edited, text.replace("design: done  # 끝남", "design: n/a # 끝남").replace("tier:", "tier: normal"));
        assert_eq!(v1_ticket_changes(&parse_ticket_text(&edited, "").unwrap().0), []);

        let record = "---\nid: C-a\nbudget:\n  architect: 1\n  fix: 1\nstatus: open\n---\n";
        assert_eq!(edit_frontmatter(record, &[("budget", None)]).unwrap(), "---\nid: C-a\nstatus: open\n---\n");
        assert_eq!(edit_frontmatter("---\nid: T-1\n---\n", &[("tier", Some("normal"))]).unwrap(), "---\nid: T-1\ntier: normal\n---\n");
        for kept in ["---\ndesign: required\ntier: hard\n---\n", "---\ndesign: n/a\ntier: normal\n---\n"] {
            assert_eq!(v1_ticket_changes(&parse_ticket_text(kept, "").unwrap().0), [], "{kept}");
        }
        // 한 줄로 적은 머리말처럼 줄을 가릴 수 없으면 바꾸지 않는다.
        assert!(edit_frontmatter("---\n{id: T-1, design: done}\n---\n", &[("design", Some("n/a"))]).is_err());
    }

    #[test]
    fn decisions_come_from_the_state_table() {
        assert_eq!(v1_state_decisions(v1!("pm_state.md")), Vec::<String>::new());
        let text = v1!("pm_state.md").replace(
            "| (예시) board | done 0 / open 0 / claimed 0 / blocked 0 |",
            "| (예시) board | done 0 |\n| 결제 창 | 물음 \\| 답 없음 |\n|  |  |\n| 하나만 |  |",
        );
        assert_eq!(v1_state_decisions(&text), ["결제 창: 물음 | 답 없음", "하나만"]);
        assert_eq!(v1_state_decisions(&text.replace('\n', "\r\n")).len(), 2);
        assert_eq!(v1_state_decisions(&format!("{text}\n## 다른 절\n| 표 | 값 |\n")).len(), 2);
    }
}
