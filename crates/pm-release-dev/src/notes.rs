//! 변경 기록의 한 판과, GitHub Release 에 넣을 글.

use crate::Reasons;
use std::path::Path;

/// GitHub Release 의 글의 상한(글자).
const NOTES_LIMIT: usize = 125_000;
const VERSION_PLACE: &str = "vX.Y.Z";
/// 글의 차례대로의 양식(제목, 본문).
const PROMPTS: [(&str, &str); 3] = [
    ("설치 프롬프트", include_str!("../notes/install.md")),
    ("업데이트 프롬프트", include_str!("../notes/update.md")),
    ("관리자 앱만 설치하는 프롬프트", include_str!("../notes/desktop.md")),
];
const UNRELEASED: &str = "## [Unreleased]";
/// 지어낸 말을 평어로 바꾸는 표의 자리.
const TERMS_FILE: &str = ".project_manager/wiki/pm_playbook.md";
const TERMS_HEADING: &str = "### 용어 대응표";

fn number(version: &str) -> &str {
    version.strip_prefix('v').unwrap_or(version)
}

/// 판 하나의 절. (머리의 줄 번호, 머리부터 다음 판 앞까지의 줄들)이고 줄 번호는 1부터다.
pub fn section(changelog: &str, version: &str) -> Option<(usize, String)> {
    section_from(changelog, &format!("## [{}] - ", number(version)))
}

fn section_from(changelog: &str, head: &str) -> Option<(usize, String)> {
    let lines: Vec<&str> = changelog.lines().collect();
    let start = lines.iter().position(|line| line.starts_with(head))?;
    let end = lines[start + 1..].iter().position(|line| line.starts_with("## ")).map_or(lines.len(), |at| start + 1 + at);
    Some((start + 1, lines[start..end].join("\n").trim_end().to_string()))
}

/// 그 판의 절이 든 변경 기록. 이미 있으면 그대로이고, 없으면 `[Unreleased]` 의 글이 그 판의 절이 된다.
pub fn with_section(changelog: &str, version: &str, today: &str) -> Result<String, String> {
    let (_, unreleased) = section_from(changelog, UNRELEASED).ok_or("CHANGELOG.md 에 `## [Unreleased]` 가 없다")?;
    let written = unreleased.lines().skip(1).any(|line| !line.trim().is_empty());
    match (section(changelog, version).is_some(), written) {
        (true, false) => Ok(changelog.to_string()),
        (true, true) => Err(format!("CHANGELOG.md 에 {version} 의 절이 있는데 `[Unreleased]` 에도 글이 있다. 그 글을 {version} 의 절로 옮긴다")),
        (false, false) => Err(format!("CHANGELOG.md 의 `[Unreleased]` 가 비었다. 채택자에게 알릴 것을 그 아래에 쓴다. 재료는 PM 홈에서 `pm delegate changelog material --since <앞 판>`")),
        (false, true) => {
            let newline = if changelog.contains("\r\n") { "\r\n" } else { "\n" };
            let at = changelog.find(UNRELEASED).expect("방금 찾은 머리") + UNRELEASED.len();
            Ok(format!("{}{newline}{newline}## [{}] - {today}{}", &changelog[..at], number(version), &changelog[at..]))
        }
    }
}

/// 백틱으로 감싼 곳을 빈칸으로 바꾼 줄. 닫히지 않은 백틱은 글자다.
fn without_code(line: &str) -> String {
    let parts: Vec<&str> = line.split('`').collect();
    let mut kept = String::new();
    for (index, part) in parts.iter().enumerate() {
        let code = index % 2 == 1 && index + 1 < parts.len();
        kept.push_str(if code { " " } else { part });
    }
    kept
}

/// 낱말의 첫머리에 온 `term` 이 있는가. 영문자는 크기를 가리지 않는다.
fn starts_a_word(line: &str, term: &str) -> bool {
    let (line, term) = (line.to_lowercase(), term.to_lowercase());
    line.match_indices(&term).any(|(at, _)| !line[..at].chars().next_back().is_some_and(char::is_alphanumeric))
}

/// `T-0000`, `ADR-0000` 꼴의 번호들.
fn numbers(line: &str) -> Vec<String> {
    let is_word = |character: char| character.is_ascii_alphanumeric() || character == '-';
    let is_number = |word: &&str| word.strip_prefix("T-").or_else(|| word.strip_prefix("ADR-")).is_some_and(|rest| rest.len() >= 4 && rest.chars().rev().take(3).all(|digit| digit.is_ascii_digit()));
    line.split(|character| !is_word(character)).filter(is_number).map(str::to_string).collect()
}

/// 표의 첫 칸에 백틱으로 적은 말들.
fn terms(playbook: &str) -> Vec<String> {
    let rows = playbook.lines().skip_while(|line| *line != TERMS_HEADING).skip(1).take_while(|line| !line.starts_with('#')).filter(|line| line.starts_with("| `"));
    rows.filter_map(|row| row.split('|').nth(1)).flat_map(|cell| cell.split('`').skip(1).step_by(2)).map(str::to_string).collect()
}

/// 채택자가 읽는 글에 쓰지 않는 말들의 까닭. 줄 번호와 말이다.
pub fn wording(repo: &Path, changelog: &str, version: &str) -> Result<Reasons, String> {
    let path = repo.join(TERMS_FILE);
    let playbook = std::fs::read_to_string(&path).map_err(|error| format!("{TERMS_FILE} 를 읽지 못했다: {error}"))?;
    let terms = terms(&playbook.replace("\r\n", "\n"));
    if terms.is_empty() {
        return Err(format!("{TERMS_FILE} 에서 `{TERMS_HEADING}` 의 표를 찾지 못했다"));
    }
    let (first, text) = section(changelog, version).ok_or_else(|| format!("CHANGELOG.md 에 {version} 의 절이 없다"))?;
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = without_code(line);
        let mut words = numbers(&line);
        words.extend(terms.iter().filter(|term| starts_a_word(&line, term)).cloned());
        if !words.is_empty() {
            found.push(format!("CHANGELOG.md {}번째 줄에 채택자가 모르는 말이 있다: {}", first + index, words.join(", ")));
        }
    }
    Ok(found)
}

/// 공개할 글. 세 양식 뒤에 그 판의 절이 온다.
pub fn compose(changelog: &str, version: &str) -> Result<String, String> {
    let (_, changes) = section(changelog, version).ok_or_else(|| format!("CHANGELOG.md 에 {version} 의 절이 없다"))?;
    let mut text = String::new();
    for (title, prompt) in PROMPTS {
        text += &format!("{title}:\n\n```text\n{}\n```\n\n", prompt.replace("\r\n", "\n").trim_end().replace(VERSION_PLACE, version));
    }
    text += &changes;
    text.push('\n');
    match text.chars().count() {
        count if count > NOTES_LIMIT => Err(format!("공개할 글이 {count}자다. GitHub 는 {NOTES_LIMIT}자까지 받는다. CHANGELOG.md 의 {version} 절을 줄인다")),
        _ => Ok(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- 새 명령\n\n## [1.0.0] - 2026-01-01\n\n- 처음\n";
    const EMPTY: &str = "# Changelog\n\n## [Unreleased]\n\n## [1.0.0] - 2026-01-01\n\n- 처음\n";

    /// 네 갈래. 줄 끝은 있던 것을 따르고, 넣은 뒤에는 바뀌지 않는다.
    #[test]
    fn the_unreleased_text_becomes_the_section() {
        for log in [LOG.to_string(), LOG.replace('\n', "\r\n")] {
            let next = with_section(&log, "v2.0.0", "2026-12-25").unwrap();
            assert_eq!(next.contains("\r\n"), log.contains("\r\n"));
            assert_eq!(next.matches('\n').count(), next.matches(if log.contains("\r\n") { "\r\n" } else { "\n" }).count());
            assert_eq!(section(&next, "v2.0.0").unwrap().1, "## [2.0.0] - 2026-12-25\n\n### Added\n\n- 새 명령");
            assert_eq!(with_section(&next, "v2.0.0", "2027-01-01").unwrap(), next);
        }
        assert!(with_section(EMPTY, "v2.0.0", "x").unwrap_err().contains("가 비었다"));
        assert_eq!(with_section(EMPTY, "v1.0.0", "x").unwrap(), EMPTY);
        assert!(with_section(LOG, "v1.0.0", "x").unwrap_err().contains("에도 글이 있다"));
        assert!(with_section("# x\n", "v1.0.0", "x").is_err());
        assert_eq!(section(LOG, "v1.0"), None);
    }

    /// 번호와 표의 말을 찾는다. 백틱 안과 낱말 가운데는 보지 않는다.
    #[test]
    fn internal_words_are_found() {
        assert_eq!(terms("### 용어 대응표\n글\n\n| 말 | 평어 |\n|---|---|\n| `seam` · `이음` | 공용 |\n| `gate` | 조건 |\n\n### 다음\n| `x` | y |\n"), ["seam", "이음", "gate"]);
        for (line, term, found) in [("delegate", "gate", false), ("Gate 를", "gate", true), ("압축", "축", false), ("(축)", "축", true), ("`gate`", "gate", false), ("`a` gate `b", "gate", true)] {
            assert_eq!(starts_a_word(&without_code(line), term), found, "{line}");
        }
        assert_eq!(numbers("T-1194, (ADR-0117) T-PFX-012 AT-0001 T-12 UTF-8 v1"), ["T-1194", "ADR-0117", "T-PFX-012"]);
    }

    #[test]
    fn the_notes_name_the_version() {
        let text = compose(LOG, "v1.0.0").unwrap();
        assert!(text.starts_with("설치 프롬프트:\n\n```text\nproject_manager v1.0.0로") && text.ends_with("## [1.0.0] - 2026-01-01\n\n- 처음\n"), "{text}");
        assert_eq!((text.matches("```").count(), text.contains(VERSION_PLACE)), (6, false));
        assert!(compose(&LOG.replace("- 처음", &"가".repeat(NOTES_LIMIT)), "v1.0.0").unwrap_err().contains("125000자까지"));
    }
}
