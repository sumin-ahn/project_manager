//! areas.md 표 문법 (Python `domain/areas_rules.py` 일부).

use regex::Regex;
use std::sync::OnceLock;

pub const AREAS_COLUMNS: [&str; 8] = ["repo", "prefix", "git", "verify", "owner", "base", "protected", "area_owner"];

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
    // dict 컴프리헨션: 같은 칼럼명이 두 번이면 첫 자리에 뒤 값이 남는다.
    let mut row: Vec<(String, String)> = Vec::new();
    for (i, h) in header.iter().enumerate() {
        let value = cells.get(i).cloned().unwrap_or_default();
        match row.iter_mut().find(|(k, _)| k == h) {
            Some(slot) => slot.1 = value,
            None => row.push((h.clone(), value)),
        }
    }
    row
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
    row.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// `registered_repos` 의 행 부분 — `repo` 칸이 빈 글이 아닌 값의 집합.
pub fn registered_repos(rows: &[Vec<(String, String)>]) -> std::collections::BTreeSet<String> {
    rows.iter().filter_map(|row| row_get(row, "repo").filter(|r| !r.is_empty()).map(str::to_string)).collect()
}

/// `_areas_row_for_prefix` 의 행 부분 — `prefix` 칸이 `prefix` 와 같은 첫 행.
pub fn row_for_prefix<'a>(rows: &'a [Vec<(String, String)>], prefix: &str) -> Option<&'a Vec<(String, String)>> {
    rows.iter().find(|row| row_get(row, "prefix") == Some(prefix))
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
        // 같은 칸 이름은 Python dict 처럼 첫 자리에 뒤 값 하나다.
        let (_, dup) = parse_areas_text("| repo | repo | prefix |\n|---|---|---|\n| x | y | P |\n");
        assert_eq!(dup[0], vec![("repo".to_string(), "y".to_string()), ("prefix".to_string(), "P".to_string())]);
    }
}
