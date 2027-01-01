//! PM 홈 문서를 커밋하기 전의 규칙(스킬 설계 3.4절). 제출과 인계가 함께 부른다.

use crate::adr_rules::changes_mission;
use crate::markdown_text::{normalized_newlines, section_name, split_sections, without_comments};
use crate::spike_rules::{spike_name, spike_state, SpikeState};
use crate::ticket_rules::parse_ticket_text;

const WIKI: &str = ".project_manager/wiki/";
const RAW: &str = "raw/";
const SPIKES: &str = "raw/spikes/";
const DECISIONS: &str = "decisions/";
const INDEX: &str = "README.md";

/// 바뀐 문서 하나. `path` 는 홈 뿌리 기준 `/` 경로, `before` 는 마지막 커밋의 글, `after` 는 지금 글이다. 없으면 None.
pub struct DocChange<'a> {
    pub path: &'a str,
    pub before: Option<&'a str>,
    pub after: Option<&'a str>,
}

/// 규칙 가운데 처음 걸린 것의 글. `shipped` 는 출하 문서인가.
pub fn doc_problem(change: &DocChange, shipped: bool) -> Option<String> {
    let path = change.path;
    if shipped {
        return Some(format!(
            "{path}: 엔진이 내보낸 문서라 다음 갱신이 덮어쓴다. 고친 곳은 되돌리고 {} 에 적는다. 이 프레임워크를 고치는 저장소면 그 슬롯에서 고친다",
            own_file(path)
        ));
    }
    let rel = path.strip_prefix(WIKI)?;
    let sealed = |text: Option<&str>| text.is_some_and(|text| spike_state(text) == SpikeState::Sealed);
    if rel.starts_with(RAW) && sealed(change.before) {
        return Some(format!("{path}: 확정한 조사는 고치지 않는다. 고친 곳은 되돌리고, 이어지는 내용은 `pm spike new <주제> '<제목>'` 로 새로 쓴다"));
    }
    // `pm spike seal` 은 스스로 올려 이 함수를 지나지 않는다.
    if rel.starts_with(SPIKES) && sealed(change.after) {
        let name = spike_name(rel).unwrap_or_else(|| rel.to_string());
        return Some(format!("{path}: 조사는 명령으로 확정한다. `status` 를 `draft` 로 되돌리고, 사용자가 확인하면: `pm spike seal {name} --user-ack {name}`"));
    }
    let name = rel.strip_prefix(DECISIONS)?;
    if change.before.is_none() && change.after.is_some() && name.ends_with(".md") && name != INDEX {
        return Some(format!("{path}: 결정 기록은 명령으로 만든다. `pm adr new --help`"));
    }
    if !is_numbered(name) {
        return None;
    }
    if change.before.is_some() && change.after.is_none() {
        let number = name.split(|letter: char| !letter.is_ascii_digit()).next().unwrap_or_default();
        return Some(format!("{path}: 발행한 결정 기록은 지우거나 이름을 바꾸지 않는다. 파일을 되돌리고, 결정을 바꾸려면: `pm adr new --supersedes {number} --title '<제목>' --slug <영문 이름> --summary '<한 줄>'`. 잘못 만든 기록이면: `pm adr discard {number} --reason '<까닭>'`"));
    }
    // 명령은 스스로 올려 이 함수를 지나지 않는다.
    let front = |text: Option<&str>| parse_ticket_text(text?, path).ok().map(|(front, _)| front);
    if front(change.before).zip(front(change.after)).is_some_and(|(before, after)| changes_mission(&before, &after)) {
        let number = name.get(..4).unwrap_or(name);
        return Some(format!(
            "{path}: 미션 범위의 결정의 상태, 관계, 범위는 명령으로 바꾼다. 머리말을 되돌리고 `pm adr edit {number} --help` 를 본다. 범위를 바꾸려면 새 결정으로 낸다: `pm adr new --supersedes {number} --help`"
        ));
    }
    let blank = adr_blank_sections(change.after?);
    (!blank.is_empty()).then(|| format!("{path}: 빈 절이 있다. {}", blank.join(", ")))
}

/// 번호가 있는 결정 기록의 파일 이름인가.
pub fn is_numbered(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_digit()) && name.ends_with(".md")
}

/// 출하 문서 대신 이 프로젝트가 적을 파일.
fn own_file(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let folder = &path[..path.len() - name.len()];
    match name.strip_suffix(".md") {
        Some(stem) if stem.starts_with("pm_") || folder.ends_with("/roles/") => format!("{folder}{stem}.local.md"),
        _ => format!("{WIKI}pm_role.local.md"),
    }
}

/// 주석을 뺀 뒤 아무 글도 없는 `## ` 절의 이름. 나온 차례대로.
pub fn adr_blank_sections(text: &str) -> Vec<String> {
    let text = without_comments(&normalized_newlines(text));
    split_sections(&text).1.iter().filter(|(_, body)| body.trim().is_empty()).map(|(heading, _)| section_name(heading).to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEALED: &str = "---\nstatus: sealed (2026-12-01)\n---\n\n## 0. 요약\n\n글\n";
    const DRAFT: &str = "---\nstatus: draft\n---\n\n## 0. 요약\n";
    const FILLED: &str = "---\nstatus: accepted\n---\n\n# ADR-0118\n\n## Context\n\n글\n";

    /// 규칙의 글과, 막지 않아야 할 문서.
    #[test]
    fn the_rules_and_what_they_leave_alone() {
        let problem = |path: &str, before: Option<&str>, after: Option<&str>, shipped: bool| doc_problem(&DocChange { path, before, after }, shipped);
        let wiki = |rel: &str| format!(".project_manager/wiki/{rel}");
        let spike = wiki("raw/spikes/coupon-2026-12-01.md");
        let sealed = format!("{spike}: 확정한 조사는 고치지 않는다. 고친 곳은 되돌리고, 이어지는 내용은 `pm spike new <주제> '<제목>'` 로 새로 쓴다");
        assert_eq!(problem(&spike, Some(SEALED), Some("바꿈"), false), Some(sealed.clone()));
        assert_eq!(problem(&spike, Some(SEALED), None, false), Some(sealed), "지운 것도 바뀐 것이다");
        let by_hand = format!("{spike}: 조사는 명령으로 확정한다. `status` 를 `draft` 로 되돌리고, 사용자가 확인하면: `pm spike seal coupon-2026-12-01 --user-ack coupon-2026-12-01`");
        assert_eq!(problem(&spike, Some(DRAFT), Some(SEALED), false), Some(by_hand.clone()));
        assert_eq!(problem(&spike, None, Some(SEALED), false), Some(by_hand), "올린 적 없는 조사도 같다");
        assert_eq!(problem(&spike, Some(DRAFT), Some(&format!("{DRAFT}더 씀\n")), false), None);
        assert_eq!(problem(&spike, Some(DRAFT), None, false), None, "쓰던 조사는 지울 수 있다");
        // 미션 범위의 결정은 상태, 관계, 범위를 손으로 바꾸지 않는다. 글과 제목, 내부 범위의 결정은 막지 않는다.
        let decision = wiki("decisions/0118-coupon.md");
        let front = |lines: &str| FILLED.replace("status: accepted", lines);
        let (mission, internal) = (front("status: accepted\nscope: mission"), front("status: accepted\nscope: internal-process"));
        for changed in ["status: deprecated\nscope: mission", "status: accepted\nscope: mission\namends: [ADR-0001]", "status: accepted\nscope: internal-process"] {
            let said = problem(&decision, Some(&mission), Some(&front(changed)), false).unwrap_or_default();
            assert!(said.starts_with(&format!("{decision}: 미션 범위의 결정의 상태, 관계, 범위는 명령으로 바꾼다.")) && said.contains("`pm adr edit 0118 --help`"), "{changed}: {said}");
        }
        assert!(problem(&decision, Some(&internal), Some(&mission), false).is_some(), "미션 범위가 되는 것도 확인을 받는다");
        assert_eq!(problem(&decision, Some(&mission), Some(&front("title: 새 제목\nstatus: accepted\nscope: mission").replace("글", "새 글")), false), None);
        assert_eq!(problem(&decision, Some(&internal), Some(&front("status: proposed\nscope: internal-process")), false), None);
        assert_eq!(problem(&wiki("raw/other/x.md"), None, Some(SEALED), false), None, "조사가 아닌 문서");
        assert_eq!(problem(&spike, None, Some(DRAFT), false), None);

        let adr = wiki("decisions/0118-coupon.md");
        assert_eq!(problem(&adr, None, Some(FILLED), false), Some(format!("{adr}: 결정 기록은 명령으로 만든다. `pm adr new --help`")));
        let blank = "# ADR\n\n> 요약\n\n## Context\n\n<!-- 안내 -->\n\n## Decision\n\n## Consequences\n\n글\n";
        assert_eq!(problem(&adr, Some(blank), Some(blank), false), Some(format!("{adr}: 빈 절이 있다. Context, Decision")));
        assert_eq!(problem(&adr, Some(blank), Some(FILLED), false), None);
        let removed = problem(&adr, Some(FILLED), None, false).unwrap();
        assert!(removed.starts_with(&format!("{adr}: 발행한 결정 기록은 지우거나 이름을 바꾸지 않는다.")) && removed.contains("`pm adr new --supersedes 0118 ") && removed.ends_with("`pm adr discard 0118 --reason '<까닭>'`"), "{removed}");
        assert_eq!(problem(&adr, None, None, false), None, "올린 적 없는 파일");
        assert_eq!(problem(&wiki("decisions/notes.md"), Some("x"), None, false), None, "번호가 없는 문서");
        assert_eq!(problem(&wiki("decisions/README.md"), None, Some("## 빈 절\n"), false), None);
        assert_eq!(problem(&wiki("decisions/README.md"), Some("x"), Some("## 빈 절\n"), false), None);
        assert_eq!(problem(&wiki("roadmap.md"), None, Some("## 빈 절\n"), false), None);

        // 처음 걸린 하나만 낸다. 적을 파일은 문서마다 다르다.
        for (path, own) in [
            ("pm_principles.md", "pm_principles.local.md"),
            ("roles/developer.md", "roles/developer.local.md"),
            ("raw/spikes/_template.md", "pm_role.local.md"),
            ("README.md", "pm_role.local.md"),
        ] {
            let text = problem(&wiki(path), Some(SEALED), Some("바꿈"), true).unwrap();
            assert!(text.contains(&format!("되돌리고 {} 에 적는다", wiki(own))) && !text.contains("확정한 조사"), "{text}");
        }
        assert_eq!(problem(&wiki("roles/my-role.md"), Some("x"), Some("y"), false), None, "채택자가 더한 파일");
    }

    /// 코드 블록이나 `###` 만 있는 절은 빈 절이 아니다. 주석만 있는 절은 빈 절이다. CRLF 도 같다.
    #[test]
    fn blank_sections_ignore_code_and_subheadings() {
        let text = "## 코드\n```\n## 안\n```\n## 소제목\n### 하나\n## 주석 (안내)\n<!-- a\n## b -->\n## 끝\n";
        assert_eq!(adr_blank_sections(text), ["주석", "끝"]);
        assert_eq!(adr_blank_sections(&text.replace('\n', "\r\n")), ["주석", "끝"]);
    }
}
