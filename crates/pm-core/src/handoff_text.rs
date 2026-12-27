//! 인계 항목의 글과 읽기(스킬 설계 3.5절). 사람은 글만 주고 나머지는 엔진이 적는다.

use crate::exit::EngineError;
use crate::log_entries::{build_log_entry, split_entries};
use crate::markdown_text::normalized_newlines;
use crate::session_history::{session_number, task_handoff_header_re};
use regex::Regex;
use std::sync::OnceLock;

/// log 머리의 task 꼬리표 앞말.
pub const TASK_TAG_PREFIX: &str = "task:";
/// 인계 글의 글자 수 한도(코드 포인트).
pub const HANDOFF_TEXT_LIMIT: usize = 3_000;
/// 엔진이 적는 줄의 처음. 사람이 준 글은 이 줄 앞까지다.
const FINISHED_LINE: &str = "- 끝난 티켓: ";
const NONE: &str = "없음";

/// 인계 글로 받을 수 없는 까닭.
pub fn handoff_text_problem(text: Option<&str>) -> Option<String> {
    let Some(text) = text.filter(|text| !text.trim().is_empty()) else { return Some("인계 글이 없다".to_string()) };
    let count = text.chars().count();
    if count > HANDOFF_TEXT_LIMIT {
        return Some(format!("인계 글이 {count}자다. {HANDOFF_TEXT_LIMIT}자까지 받는다"));
    }
    (!split_entries(text).1.is_empty()).then(|| "인계 글에 항목 머리(`## [날짜]`)로 읽히는 줄이 있다. 그 줄을 고친다".to_string())
}

/// 엔진이 적는 것. 빈 목록은 `없음` 으로 나온다. `slots` 와 `left` 는 비면 줄이 없다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandoffFacts {
    pub finished: Vec<String>,
    pub open: Vec<String>,
    /// 빌린 슬롯마다의 `<슬롯>: <브랜치> <커밋>, <시험 상태>`.
    pub slots: Vec<String>,
    pub todos: Vec<String>,
    /// `--force-handoff` 로 남긴 변경.
    pub left: Vec<String>,
}

pub fn list_or_none(items: &[String], separator: &str) -> String {
    if items.is_empty() { NONE.to_string() } else { items.join(separator) }
}

/// log 에 더할 인계 항목(앞의 빈 줄 포함).
pub fn handoff_entry(task: &str, number: u64, date: &str, text: &str, facts: &HandoffFacts) -> String {
    let mut lines = vec![
        format!("{FINISHED_LINE}{}", list_or_none(&facts.finished, ", ")),
        format!("- 열린 티켓: {}", list_or_none(&facts.open, ", ")),
    ];
    lines.extend(facts.slots.iter().map(|slot| format!("- 작업 폴더 {slot}")));
    lines.push(format!("- 열린 할 일: {}", list_or_none(&facts.todos, "; ")));
    if !facts.left.is_empty() {
        lines.push(format!("- 남긴 변경: {}", facts.left.join("; ")));
    }
    let title = format!("PM {number}차 ({TASK_TAG_PREFIX}{task}) → 다음 PM 세션");
    build_log_entry("handoff", None, &title, &format!("{}\n\n{}", text.trim_matches('\n'), lines.join("\n")), date)
}

fn is_one(names: &[String], task: &str) -> bool {
    names.iter().any(|name| name == task)
}

/// 이 task 의 마지막 인계 항목의 자리와 차수.
fn last_of_task(entries: &[(&str, &str)], names: &[String]) -> Result<Option<(usize, u64)>, EngineError> {
    let found = entries.iter().enumerate().rev().find_map(|(index, (_, entry))| {
        let caps = task_handoff_header_re().captures(entry).filter(|caps| caps.get(0).is_some_and(|whole| whole.start() == 0) && is_one(names, &caps["task"]))?;
        Some((index, caps["num"].to_string()))
    });
    found.map(|(index, digits)| Ok((index, session_number(&digits)?))).transpose()
}

/// 적힌 인계 항목 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastHandoff {
    pub number: u64,
    /// 사람이 준 글. 엔진이 적은 줄이 없는 옛 항목은 본문 전체다.
    pub text: String,
    /// 엔진이 적은 끝난 티켓.
    pub finished: Vec<String>,
}

/// 이 task 의 마지막 인계 항목. `names` 는 지금 이름과 지난 이름들이다.
pub fn last_handoff(log: &str, names: &[String]) -> Result<Option<LastHandoff>, EngineError> {
    let log = normalized_newlines(log);
    let (_, entries) = split_entries(&log);
    let Some((index, number)) = last_of_task(&entries, names)? else { return Ok(None) };
    let body = entries[index].1.split_once('\n').map_or("", |(_, body)| body);
    let (text, facts) = body.rsplit_once(&format!("\n{FINISHED_LINE}")).unwrap_or((body, NONE));
    let finished = facts.lines().next().unwrap_or(NONE);
    let finished = if finished == NONE { Vec::new() } else { finished.split(", ").map(str::to_string).collect() };
    Ok(Some(LastHandoff { number, text: text.trim_matches('\n').to_string(), finished }))
}

/// 티켓 항목의 머리. `## [날짜] <종류> | [[T-…]] — <제목> (task:<task>)`.
fn ticket_head_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^## \[[^\]]*\] [^|]*\| \[\[(?P<id>T-[^\]]+)\]\] .*\(task:(?P<task>[^)]+)\)\s*$").expect("상수 정규식"))
}

/// 마지막 인계 뒤에(없으면 처음부터) 이 task 의 꼬리표로 적힌 티켓의 번호. 나온 차례이고 중복이 없다. `current.md` 만 읽는다. 옮긴 항목은 남은
/// 항목보다 앞선 것이라 볼 일이 없다.
pub fn tickets_after_handoff(log: &str, names: &[String]) -> Result<Vec<String>, EngineError> {
    let (_, entries) = split_entries(log);
    let after = last_of_task(&entries, names)?.map_or(0, |(index, _)| index + 1);
    let mut found: Vec<String> = Vec::new();
    for (_, entry) in &entries[after..] {
        let Some(caps) = entry.lines().next().and_then(|head| ticket_head_re().captures(head)) else { continue };
        if is_one(names, &caps["task"]) && !found.iter().any(|id| *id == caps["id"]) {
            found.push(caps["id"].to_string());
        }
    }
    Ok(found)
}

/// log 머리의 task 꼬리표.
fn task_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\(task:([^)]+)\)").expect("상수 정규식"))
}

/// 마지막 인계 뒤에(없으면 처음부터) 적힌 기록의 수와 마지막 것의 머리(`## ` 를 뺀 글). 이 task 의 꼬리표가 있거나 꼬리표가 없는 것만 센다.
pub fn records_after_handoff(log: &str, names: &[String]) -> Result<(usize, Option<String>), EngineError> {
    let log = normalized_newlines(log);
    let (_, entries) = split_entries(&log);
    let after = last_of_task(&entries, names)?.map_or(0, |(index, _)| index + 1);
    let heads = entries[after..].iter().filter_map(|(_, entry)| entry.lines().next());
    let own = heads.filter(|head| {
        let mut tags = task_tag_re().captures_iter(head).map(|caps| is_one(names, &caps[1])).peekable();
        tags.peek().is_none() || tags.any(|own| own)
    });
    let found: Vec<&str> = own.collect();
    Ok((found.len(), found.last().map(|head| head.trim_start_matches("## ").trim_end().to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "다음: T-0018 을 맡긴다.\n\n- 사용자가 정할 것: 만료 기준";

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn facts() -> HandoffFacts {
        let of = |items: &[&str]| items.iter().map(|item| item.to_string()).collect::<Vec<_>>();
        HandoffFacts {
            finished: of(&["T-0012", "T-0013"]),
            open: of(&["T-0018"]),
            slots: of(&["work/shop_1: task/coupon 2399d8c, 기록 없음: `t`"]),
            todos: of(&["3. 환불 문구", "4. 메일"]),
            left: of(&["work/shop_1 의 a.py, b.py"]),
        }
    }

    /// 항목의 글자. 빈 목록은 `없음` 이거나 줄이 없다. 준 글은 그대로 다시 읽힌다.
    #[test]
    fn an_entry_reads_back_as_written() {
        let entry = handoff_entry("main", 53, "2026-12-24", TEXT, &facts());
        assert_eq!(
            entry,
            format!("\n## [2026-12-24] handoff | PM 53차 (task:main) → 다음 PM 세션\n\n{TEXT}\n\n- 끝난 티켓: T-0012, T-0013\n- 열린 티켓: T-0018\n- 작업 폴더 work/shop_1: task/coupon 2399d8c, 기록 없음: `t`\n- 열린 할 일: 3. 환불 문구; 4. 메일\n- 남긴 변경: work/shop_1 의 a.py, b.py\n")
        );
        assert_eq!(split_entries(&entry).1.len(), 1);
        for text in [entry.clone(), entry.replace('\n', "\r\n")] {
            assert_eq!(last_handoff(&text, &names(&["main"])).unwrap(), Some(LastHandoff { number: 53, text: TEXT.to_string(), finished: facts().finished }));
        }
        let empty = handoff_entry("main", 1, "2026-12-24", TEXT, &HandoffFacts::default());
        assert_eq!(last_handoff(&empty, &names(&["main"])).unwrap().unwrap().finished, Vec::<String>::new());
        assert!(empty.ends_with("\n\n- 끝난 티켓: 없음\n- 열린 티켓: 없음\n- 열린 할 일: 없음\n"), "{empty}");
    }

    /// 받지 않는 글. 한도의 글과 `##` 제목은 받는다.
    #[test]
    fn unusable_texts_are_named() {
        for bad in [None, Some(""), Some(" \n\t"), Some("앞\n## [2026-12-24] fix | x")] {
            assert!(handoff_text_problem(bad).is_some(), "{bad:?}");
        }
        assert!(handoff_text_problem(Some(&"가".repeat(3_001))).unwrap().contains("3001자"));
        for good in ["가".repeat(3_000), "## 다음\n글".to_string()] {
            assert_eq!(handoff_text_problem(Some(&good)), None);
        }
    }

    /// 마지막 인계 뒤의 이 task 의 기록과 꼬리표 없는 기록만 센다. 인계가 없으면 처음부터다. 제목 속의 다른 task 이름은 상관없다.
    #[test]
    fn records_after_the_handoff_are_counted() {
        let entry = |head: &str| format!("\n## [2026-12-24] {head}\n\n- x\n");
        let handoff = handoff_entry("main", 7, "2026-12-20", "글", &HandoffFacts::default());
        let later = [entry("feat | [[T-0002]] — (task:doc) 를 고침 (task:main)"), entry("checkpoint | (task:doc) — 남의 것"), entry("lint | 꼬리표 없음")].concat();
        for log in [format!("# log\n{}{handoff}{later}", entry("lint | 앞")), format!("# log\n{}{handoff}{later}", entry("lint | 앞")).replace('\n', "\r\n")] {
            assert_eq!(records_after_handoff(&log, &names(&["main"])).unwrap(), (2, Some("[2026-12-24] lint | 꼬리표 없음".to_string())));
            assert_eq!(records_after_handoff(&log, &names(&["new"])).unwrap().0, 2, "인계가 없으면 꼬리표 없는 것 모두");
        }
        assert_eq!(records_after_handoff(&format!("# log\n{handoff}"), &names(&["main"])).unwrap(), (0, None));
        assert_eq!(records_after_handoff("", &names(&["main"])).unwrap(), (0, None));
    }

    /// 다른 task 의 항목은 보지 않는다. 채우지 않은 옛 인계는 본문 전체가 글이다.
    #[test]
    fn only_this_task_counts() {
        let head = |kind: &str, id: &str, task: &str| format!("\n## [2026-12-24] {kind} | [[{id}]] — 제목 (task:{task})\n\n- x\n");
        let old = "\n## [2026-12-20] handoff | PM 7차 (task:main) → 다음 PM 세션\n\n- <!-- PM: 채울 것 -->\n";
        let other = handoff_entry("doc", 9, "2026-12-24", "다른 글", &HandoffFacts::default());
        let checkpoint = build_log_entry("checkpoint", Some("main"), "[[T-0099]] 를 봄", "글", "2026-12-24");
        let log = format!(
            "# log\n{}{old}{}{}{other}{}{checkpoint}{}",
            head("feat", "T-0001", "main"),
            head("feat", "T-0002", "main"),
            head("fix", "T-0003", "doc"),
            head("fix", "T-a-004", "main"),
            head("fix", "T-0002", "main")
        );
        assert_eq!(tickets_after_handoff(&log, &names(&["main"])).unwrap(), ["T-0002", "T-a-004"]);
        // 이름을 바꾼 task. 앞 이름의 인계 뒤에 두 이름으로 적힌 티켓을 센다.
        assert_eq!(tickets_after_handoff(&format!("{log}{}", head("feat", "T-0005", "coupon")), &names(&["coupon", "main"])).unwrap(), ["T-0002", "T-a-004", "T-0005"]);
        assert_eq!(last_handoff(&log, &names(&["coupon", "main"])).unwrap().unwrap().number, 7);
        assert_eq!(last_handoff(&log, &names(&["coupon"])).unwrap(), None);
        assert_eq!(tickets_after_handoff(&log, &names(&["doc"])).unwrap(), Vec::<String>::new());
        assert_eq!(tickets_after_handoff(&head("feat", "T-0001", "new"), &names(&["new"])).unwrap(), ["T-0001"]);
        assert_eq!(last_handoff(&log, &names(&["main"])).unwrap(), Some(LastHandoff { number: 7, text: "- <!-- PM: 채울 것 -->".to_string(), finished: Vec::new() }));
        assert_eq!(last_handoff(&log, &names(&["ma"])).unwrap(), None);
    }
}
