//! 라운드 파일 이름·헤더 규약과 조회용 이어붙이기 (Python `domain/round_rules.py` 일부).

use pm_pycompat::pyfmt::py_repr_str;
use regex::Regex;

pub const ROLE_LABELS: [(&str, &str); 5] = [
    ("architect", "설계"),
    ("developer", "구현 보충"),
    ("code-reviewer", "리뷰"),
    ("researcher", "조사"),
    ("additional-reviewer", "추가 리뷰"),
];

pub fn is_role(role: &str) -> bool {
    ROLE_LABELS.iter().any(|(r, _)| *r == role)
}

/// `RoundsError` — 문구는 파이썬과 같다.
#[derive(Debug, Clone, PartialEq)]
pub struct RoundsError(pub String);

impl std::fmt::Display for RoundsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 라운드 파일 하나 (`Round`).
#[derive(Debug, Clone)]
pub struct Round {
    pub ordinal: u64,
    pub role: String,
    /// 파일 이름 (`path.name`).
    pub file_name: String,
    pub text: String,
    pub pending: bool,
}

const WINDOWS_RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];

fn is_windows_reserved(stem: &str) -> bool {
    let up = stem.to_uppercase();
    if WINDOWS_RESERVED.contains(&up.as_str()) {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = up.strip_prefix(prefix) {
            if rest.len() == 1 && ('1'..='9').contains(&rest.chars().next().unwrap()) {
                return true;
            }
        }
    }
    false
}

/// `PurePosixPath(t).name` / `PureWindowsPath(t).name` 가 t 자신인지 — 구분자·드라이브·상위 이동이 없는가.
fn is_single_path_segment(text: &str) -> bool {
    !(text.contains('/') || text.contains('\\') || text == "." || text == "..")
}

/// `_safe_ticket_id` — 라운드 디렉터리 한 마디로 쓸 수 있는 ID 인가.
pub fn safe_ticket_id(ticket_id: &str) -> Result<&str, RoundsError> {
    let bad = || RoundsError(format!("라운드 디렉터리 이름으로 쓸 수 없는 티켓 ID: {}", py_repr_str(ticket_id)));
    if ticket_id.is_empty() || ticket_id == "." || ticket_id == ".." {
        return Err(bad());
    }
    let stem = ticket_id.split('.').next().unwrap_or("");
    if !is_single_path_segment(ticket_id)
        || ticket_id.contains(':')
        || ticket_id != ticket_id.trim_end_matches([' ', '.'])
        || is_windows_reserved(stem)
    {
        return Err(bad());
    }
    Ok(ticket_id)
}

/// `parse_round_filename` — `NN-<role>.md` 를 (순번, 역할)로. 문법이 어긋나면 None.
pub fn parse_round_filename(name: &str) -> Option<(u64, String)> {
    let stem = name.strip_suffix(".md")?;
    let (digits, role) = stem.split_once('-')?;
    // 파이썬 `\d+` 는 유니코드 숫자도 받지만 정규 형태 왕복 대조가 ASCII 2자리 표기를 요구한다.
    if digits.is_empty() || !digits.chars().all(crate::ticket_rules::is_py_digit) {
        return None;
    }
    if role.is_empty() || role.contains(['\r', '\n']) || !is_role(role) {
        return None;
    }
    let ordinal: u64 = digits.parse().ok()?;
    if ordinal < 1 || format!("{ordinal:02}-{role}.md") != name {
        return None;
    }
    Some((ordinal, role.to_string()))
}

/// `_round_stem`.
pub fn round_stem(ordinal: u64, role: &str) -> String {
    format!("{ordinal:02}-{role}")
}

/// `_round_header_re(role).fullmatch(line)` — `## <라벨> (<role> · YYYY-MM-DD)`.
pub fn round_header_matches(role: &str, line: &str) -> bool {
    let re = Regex::new(&format!(r"\A## [^\r\n]+ \({} · \d{{4}}-\d{{2}}-\d{{2}}\)\z", regex::escape(role)))
        .expect("헤더 정규식");
    re.is_match(line)
}

/// `render_rounds_for_show`.
pub fn render_rounds_for_show(rounds: &[Round]) -> String {
    let mut sorted: Vec<&Round> = rounds.iter().collect();
    sorted.sort_by(|a, b| (a.ordinal, &a.role).cmp(&(b.ordinal, &b.role)));
    let blocks: Vec<String> = sorted
        .iter()
        .map(|item| {
            let marker = if item.pending { " (산출 없음)" } else { "" };
            let body = if item.text.ends_with(['\n', '\r']) {
                item.text.clone()
            } else {
                format!("{}\n", item.text)
            };
            format!("--- {}{marker} ---\n{body}", round_stem(item.ordinal, &item.role))
        })
        .collect();
    blocks.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_filename_grammar() {
        assert_eq!(parse_round_filename("01-developer.md"), Some((1, "developer".into())));
        assert_eq!(parse_round_filename("100-architect.md"), Some((100, "architect".into())));
        assert_eq!(parse_round_filename("1-developer.md"), None);
        assert_eq!(parse_round_filename("001-developer.md"), None);
        assert_eq!(parse_round_filename("01-dev.md"), None);
        assert_eq!(parse_round_filename("01-developer.txt"), None);
        assert_eq!(parse_round_filename("00-developer.md"), None);
    }

    #[test]
    fn safe_ticket_id_rejects_paths() {
        assert!(safe_ticket_id("T-0001").is_ok());
        for bad in ["", ".", "..", "a/b", "a\\b", "C:x", "x.", "x ", "CON", "com1.txt"] {
            assert!(safe_ticket_id(bad).is_err(), "{bad}");
        }
        assert_eq!(
            safe_ticket_id("a/b").unwrap_err().0,
            "라운드 디렉터리 이름으로 쓸 수 없는 티켓 ID: 'a/b'"
        );
    }

    #[test]
    fn header_grammar() {
        assert!(round_header_matches("developer", "## 구현 보충 (developer · 2026-12-01)"));
        assert!(round_header_matches("developer", "## 재작업 (developer · 2026-12-01)"));
        assert!(!round_header_matches("developer", "## 구현 (architect · 2026-12-01)"));
    }
}
