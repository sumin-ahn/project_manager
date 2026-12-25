//! 설계 조사 문서의 이름, 상태, 새 문서와 확정(스킬 설계 3.7절).

use crate::adr_rules::yaml_value;
use crate::markdown_text::{normalized_newlines, section_name, split_sections, strip_code, without_bom, without_comments};
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpikeState {
    Draft,
    Sealed,
    Other,
}

const DELIMITER: &str = "---";
const STATUS: &str = "status";
const SEALED: &str = "sealed";
const DRAFT: &str = "draft";

/// 머리말의 줄들과 나머지 글. 첫 줄이 `---` 이고 닫힌 것만이다. 줄 끝은 LF 여야 한다.
fn split_front(text: &str) -> Option<(Vec<&str>, &str)> {
    let after = without_bom(text).strip_prefix("---\n")?;
    let end = after.find("\n---\n")?;
    Some((after[..end].split('\n').collect(), &after[end + "\n---\n".len()..]))
}

/// 머리말 줄의 값. ` #` 뒤의 주석과 따옴표를 뗀다.
fn front_value<'t>(line: &'t str, key: &str) -> Option<&'t str> {
    let value = line.strip_prefix(key)?.strip_prefix(':')?;
    Some(without_yaml_comment(value).trim().trim_matches(['\'', '"']))
}

fn without_yaml_comment(line: &str) -> &str {
    line.find(" #").map_or(line, |at| &line[..at])
}

/// 머리말의 `status` 줄. 대소문자 없이 `draft`, `sealed` 로 시작하는가를 본다. 머리말이나 줄이 없으면 Other.
pub fn spike_state(text: &str) -> SpikeState {
    let text = normalized_newlines(text);
    let Some((front, _)) = split_front(&text) else { return SpikeState::Other };
    let status = front.iter().find_map(|line| front_value(line, STATUS)).unwrap_or_default().to_lowercase();
    match status {
        status if status.starts_with(DRAFT) => SpikeState::Draft,
        status if status.starts_with(SEALED) => SpikeState::Sealed,
        _ => SpikeState::Other,
    }
}

/// 머리말이 있는가. 없으면 확정할 자리가 없다.
pub fn has_front(text: &str) -> bool {
    split_front(&normalized_newlines(text)).is_some()
}

/// 머리말의 제목.
pub fn spike_title(text: &str) -> Option<String> {
    let text = normalized_newlines(text);
    split_front(&text)?.0.iter().find_map(|line| front_value(line, "title")).filter(|title| !title.is_empty()).map(str::to_string)
}

/// `.project_manager/wiki/raw/spikes/`, `raw/spikes/` 머리와 `.md` 꼬리를 떼고 `\\` 를 `/` 로 바꾼 이름. `..`, 절대 경로, 빈 값은 None.
pub fn spike_name(given: &str) -> Option<String> {
    let given = given.trim().replace('\\', "/");
    let name = given.strip_prefix(".project_manager/wiki/").unwrap_or(&given);
    let name = name.strip_prefix("raw/spikes/").unwrap_or(name);
    let name = name.strip_suffix(".md").unwrap_or(name);
    let safe = !name.is_empty() && name.split('/').all(|part| !part.is_empty() && !part.starts_with('.') && !part.contains(':'));
    safe.then(|| name.to_string())
}

/// 양식의 머리말(처음 `---` 부터)과 본문에서 새 조사를 만든다. `title`, `created`, `status`, `session` 줄은 값으로 바꾼다.
pub fn new_spike(template: &str, title: &str, date: &str, session: &str) -> Result<String, String> {
    let template = normalized_newlines(template);
    let start = template.lines().scan(0, |at, line| {
        let here = *at;
        *at += line.len() + 1;
        Some((here, line))
    });
    let start = start.filter(|(_, line)| *line == DELIMITER).map(|(at, _)| at).next().unwrap_or(template.len());
    let (front, body) = split_front(&template[start..]).ok_or("조사 양식에 머리말(`---`)이 없다")?;
    let text = |value: &str| yaml_value(&Value::Str(value.to_string()));
    let values = [("title", text(title)), ("created", date.to_string()), (STATUS, DRAFT.to_string()), ("session", text(session))];
    let front: Vec<String> = front
        .iter()
        .map(|line| match values.iter().find(|(key, _)| line.strip_prefix(key).is_some_and(|rest| rest.starts_with(':'))) {
            Some((key, value)) => format!("{key}: {value}"),
            None => line.to_string(),
        })
        .collect();
    Ok(format!("{DELIMITER}\n{}\n{DELIMITER}\n{body}", front.join("\n")))
}

/// 채우지 않은 `<…>` 자리. 한글이 든 것만 본다(`Vec<String>` 같은 글은 자리가 아니다).
fn slot_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^<>\n]*[가-힣][^<>\n]*>").expect("상수 정규식"))
}

/// 확정한 글과 지운 절의 이름. Err 는 남은 빈칸 전부다. 머리말이 있는 글만 받는다.
pub fn sealed_text(text: &str, template: &str, date: &str) -> Result<(String, Vec<String>), Vec<String>> {
    let crlf = text.contains("\r\n");
    let text = normalized_newlines(text);
    let Some((front, body)) = split_front(&text) else { return Err(vec!["머리말".to_string()]) };
    let shipped: Vec<(String, String)> = split_sections(&without_comments(&normalized_newlines(template))).1;
    let untouched = |heading: &str, content: &str| shipped.iter().position(|(name, guide)| name.trim() == heading.trim() && guide.trim() == content.trim());
    let (preamble, sections) = split_sections(&without_comments(body));
    let (mut kept, mut dropped, mut blank) = (String::new(), Vec::new(), Vec::new());
    for (heading, content) in &sections {
        match untouched(heading, content) {
            Some(0) => blank.push(section_name(heading).to_string()),
            Some(_) => {
                dropped.push(section_name(heading).to_string());
                continue;
            }
            None => {}
        }
        kept.push_str(&format!("{}\n\n{}\n\n", heading.trim_end(), content.trim()));
    }
    if sections.len() == dropped.len() {
        blank.push("절이 하나도 없음".to_string());
    }
    let checked = format!("{}\n{preamble}\n{kept}", front.iter().map(|line| without_yaml_comment(line)).collect::<Vec<_>>().join("\n"));
    for slot in slot_re().find_iter(&strip_code(&checked)) {
        if !blank.iter().any(|known| known == slot.as_str()) {
            blank.push(slot.as_str().to_string());
        }
    }
    if !blank.is_empty() {
        return Err(blank);
    }
    let status = format!("{STATUS}: {SEALED} ({date})");
    let mut lines: Vec<String> = front.iter().map(|line| line.to_string()).collect();
    match lines.iter_mut().find(|line| front_value(line, STATUS).is_some()) {
        Some(line) => *line = status,
        None => lines.push(status),
    }
    let preamble = if preamble.trim().is_empty() { "\n".to_string() } else { format!("{}\n\n", preamble.trim_end()) };
    let sealed = format!("{DELIMITER}\n{}\n{DELIMITER}\n{preamble}{}\n", lines.join("\n"), kept.trim_end());
    Ok((if crlf { sealed.replace('\n', "\r\n") } else { sealed }, dropped))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE: &str = include_str!("../../../.project_manager/wiki/raw/spikes/_template.md");

    #[test]
    fn state_reads_the_status_line() {
        let with = |status: &str| spike_state(&format!("---\ntitle: x\nstatus: {status}\n---\n\nstatus: sealed\n"));
        assert_eq!([with("draft"), with("DRAFT  # sealed 는 나중"), with("'draft'")], [SpikeState::Draft; 3]);
        assert_eq!([with("sealed (2026-12-01)"), with("Sealed")], [SpikeState::Sealed; 2]);
        assert_eq!([with("proposed"), with("")], [SpikeState::Other; 2]);
        assert_eq!(spike_state("---\r\nstatus: sealed\r\n---\r\n"), SpikeState::Sealed);
        assert_eq!([spike_state("status: draft\n"), spike_state("---\nstatus: draft\n"), spike_state("---\ntitle: x\n---\n")], [SpikeState::Other; 3]);
    }

    #[test]
    fn names_come_from_paths_and_never_leave_the_folder() {
        for given in ["coupon-2026-12-24", "raw/spikes/coupon-2026-12-24.md", r"raw\spikes\coupon-2026-12-24.md", ".project_manager/wiki/raw/spikes/coupon-2026-12-24.md"] {
            assert_eq!(spike_name(given).as_deref(), Some("coupon-2026-12-24"), "{given}");
        }
        assert_eq!(spike_name("web/arch-2026-12-24").as_deref(), Some("web/arch-2026-12-24"));
        for given in ["", " ", "../x", "raw/spikes/../../x.md", "/etc/x", r"C:\x", "a//b", ".md"] {
            assert_eq!(spike_name(given), None, "{given:?}");
        }
    }

    #[test]
    fn new_spike_fills_the_front_and_keeps_the_body() {
        let text = new_spike(TEMPLATE, "쿠폰: '만료' 기준", "2026-12-24", "main/architect").unwrap();
        assert!(text.starts_with("---\ntitle: '쿠폰: ''만료'' 기준'\ncreated: 2026-12-24\ntype: spike\nstatus: draft\nsession: main/architect\nrelated: []"), "{text}");
        assert!(text.contains("\n## 0. 한 줄 요약 + 권고\n"));
        assert_eq!((spike_state(&text), spike_title(&text).is_some()), (SpikeState::Draft, true));
        assert!(new_spike("머리말 없음\n", "t", "d", "s").is_err());
    }

    /// 채우지 않은 첫 절, `<…>` 자리, 남은 절이 없는 글은 확정하지 않는다. 안내만 남은 절과 주석은 지우고 코드 안의 것은 그대로 둔다.
    #[test]
    fn sealing_drops_guides_and_refuses_blanks() {
        let new = new_spike(TEMPLATE, "제목", "2026-12-24", "main").unwrap();
        let blanks = sealed_text(&new, TEMPLATE, "2026-12-24").unwrap_err();
        assert_eq!(blanks, ["0. 한 줄 요약 + 권고"]);
        let body = "\n앞말\n\n## 0. 한 줄 요약 + 권고\n\n30일로 한다. <!-- 메모 -->\n\n## 1. 배경\n\n`<이름>` 과\n\n```\n<!-- 예 -->\n<코드 안>\n```\n\n## 5. ticket 분할안 (DRAFT — 발행은 PM)\n\n";
        let front = &new[..new.find("\n---\n").unwrap() + 5];
        let text = format!("{front}{body}");
        let (sealed, dropped) = sealed_text(&text, TEMPLATE, "2026-12-25").unwrap();
        assert_eq!(dropped, ["5. ticket 분할안"]);
        assert!(sealed.contains("\nstatus: sealed (2026-12-25)\n") && sealed.contains("```\n<!-- 예 -->\n<코드 안>\n```"), "{sealed}");
        assert!(sealed.contains("\n앞말\n\n## 0. 한 줄 요약 + 권고\n\n30일로 한다.\n\n## 1. 배경\n") && !sealed.contains("메모"), "{sealed}");
        assert_eq!(spike_state(&sealed), SpikeState::Sealed);
        let (crlf, _) = sealed_text(&text.replace('\n', "\r\n"), TEMPLATE, "2026-12-25").unwrap();
        assert_eq!(crlf, sealed.replace('\n', "\r\n"));

        let open = text.replace("앞말", "## 2. 옵션\n\n### 옵션 A — <옵션명>\n");
        assert_eq!(sealed_text(&open, TEMPLATE, "d").unwrap_err(), ["<옵션명>"]);
        assert_eq!(sealed_text(&format!("{front}\n글만 있다\n"), TEMPLATE, "d").unwrap_err(), ["절이 하나도 없음"]);
    }
}
