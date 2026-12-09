//! areas.md 표 문법 (Python `domain/areas_rules.py` 일부).

use regex::Regex;
use std::sync::OnceLock;

const AREAS_COLUMNS: [&str; 8] = ["repo", "prefix", "git", "verify", "owner", "base", "protected", "area_owner"];

fn sep_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\|[\s:|-]+\|?$").unwrap())
}

/// `_split_areas_row` — 표 행이 아니면 None.
pub fn split_areas_row(line: &str) -> Option<Vec<String>> {
    let s = pm_pycompat::pyfmt::py_strip(line);
    if !s.starts_with('|') || sep_re().is_match(s) {
        return None;
    }
    let inner = s.trim_matches('|');
    Some(inner.split('|').map(|c| pm_pycompat::pyfmt::py_strip(c).to_string()).collect())
}

/// `_areas_row_dict` — 데이터 행 → (칼럼명, 값) 목록.
pub fn areas_row_dict(header: &[String], cells: &[String]) -> Vec<(String, String)> {
    if cells.len() > header.len() {
        return cells
            .iter()
            .enumerate()
            .map(|(i, c)| (AREAS_COLUMNS.get(i).map(|s| s.to_string()).unwrap_or(format!("col{i}")), c.clone()))
            .collect();
    }
    header
        .iter()
        .enumerate()
        .map(|(i, h)| (h.clone(), cells.get(i).cloned().unwrap_or_default()))
        .collect()
}

/// `_parse_areas` 의 글 처리 — (헤더, 행 목록).
pub fn parse_areas_text(text: &str) -> (Vec<String>, Vec<Vec<(String, String)>>) {
    let mut header: Vec<String> = Vec::new();
    let mut rows = Vec::new();
    for line in pm_pycompat::pyfmt::py_splitlines(text, false) {
        let Some(cells) = split_areas_row(line) else { continue };
        if header.is_empty() {
            header = cells.iter().map(|c| c.to_lowercase()).collect();
            continue;
        }
        rows.push(areas_row_dict(&header, &cells));
    }
    (header, rows)
}

pub fn row_get<'a>(row: &'a [(String, String)], key: &str) -> Option<&'a str> {
    // dict 컴프리헨션: 같은 칼럼명이 두 번이면 뒤 값이 남는다.
    row.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_registry_table() {
        let text = "# Area\n\n| repo | prefix | area_owner |\n|---|---|---|\n| pm |  | me@x |\n| a | b | c | d |\n";
        let (header, rows) = parse_areas_text(text);
        assert_eq!(header, vec!["repo", "prefix", "area_owner"]);
        assert_eq!(row_get(&rows[0], "area_owner"), Some("me@x"));
        assert_eq!(row_get(&rows[0], "prefix"), Some(""));
        // 헤더보다 넓은 행은 canonical 순서로 읽는다.
        assert_eq!(row_get(&rows[1], "git"), Some("c"));
    }
}
