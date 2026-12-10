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

/// `verify_rounds` 문제 코드 — 파일 이름 문법·역할 위반, 순번 빈틈, 순번 중복, 빈 양식 그대로.
pub const PROBLEM_NAME: &str = "round-name";
pub const PROBLEM_GAP: &str = "round-gap";
pub const PROBLEM_DUPLICATE: &str = "round-dup";
pub const PROBLEM_PENDING: &str = "round-pending";

/// `RoundProblem` — 라운드 검증 한 건(코드와 사람용 상세).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundProblem {
    pub code: &'static str,
    pub detail: String,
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

/// `_require_role` — 라운드 역할이 아니면 거부한다.
pub fn require_role(role: &str) -> Result<&str, RoundsError> {
    if is_role(role) {
        return Ok(role);
    }
    let allowed: Vec<&str> = ROLE_LABELS.iter().map(|(r, _)| *r).collect();
    Err(RoundsError(format!("라운드 역할이 아니다: {} (허용: {})", py_repr_str(role), allowed.join(", "))))
}

/// `round_filename` — `NN-<role>.md`. 순번은 2자리 zero-pad(100 이상은 자릿수가 늘어난다).
/// 검사 순서는 `_round_stem` 과 같다(순번, 역할).
pub fn round_filename(ordinal: u64, role: &str) -> Result<String, RoundsError> {
    if ordinal < 1 {
        return Err(RoundsError(format!("라운드 순번은 1 이상의 정수여야 한다: {ordinal}")));
    }
    require_role(role)?;
    Ok(format!("{}.md", round_stem(ordinal, role)))
}

/// `_round_stem` 의 글 만들기 — 이름 검사를 지난 라운드의 구분선 그리기 전용(검사는 `round_filename`).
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

/// `round_form.verify_rounds` 의 판정(폴더를 읽은 뒤). `entries` 는 점 접두를 뺀 폴더 항목의 (이름, 파일인가)를 이름
/// 글자 순으로 정렬한 것이다. `is_pending(이름, 역할)` 은 이름 문법을 지난 라운드마다 (순번, 역할) 순으로 한 번씩
/// 부른다. 문제 순서는 이름(항목 차례), 중복, 빈틈, 대기다.
pub fn round_problems<E>(
    entries: &[(String, bool)],
    mut is_pending: impl FnMut(&str, &str) -> Result<bool, E>,
) -> Result<Vec<RoundProblem>, E> {
    let mut problems = Vec::new();
    let mut valid: Vec<(u64, String, &str)> = Vec::new();
    for (name, is_file) in entries {
        let parsed = if *is_file { parse_round_filename(name) } else { None };
        match parsed {
            Some((ordinal, role)) => valid.push((ordinal, role, name.as_str())),
            None => problems.push(RoundProblem { code: PROBLEM_NAME, detail: format!("라운드 파일 이름 문법 위반: {name}") }),
        }
    }
    valid.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let mut roles_by_ordinal: std::collections::BTreeMap<u64, Vec<&str>> = std::collections::BTreeMap::new();
    for (ordinal, role, _) in &valid {
        roles_by_ordinal.entry(*ordinal).or_default().push(role);
    }
    // 한 순번의 역할은 `valid` 를 (순번, 역할)로 정렬한 차례라 이미 글자 순이다(Python 의 `sorted(roles)` 와 같다).
    for (ordinal, roles) in &roles_by_ordinal {
        if roles.len() > 1 {
            problems.push(RoundProblem { code: PROBLEM_DUPLICATE, detail: format!("순번 중복 {ordinal:02}: {}", roles.join(", ")) });
        }
    }
    if let Some(&highest) = roles_by_ordinal.keys().next_back() {
        let missing: Vec<String> =
            (1..=highest).filter(|number| !roles_by_ordinal.contains_key(number)).map(|number| format!("{number:02}")).collect();
        if !missing.is_empty() {
            problems.push(RoundProblem { code: PROBLEM_GAP, detail: format!("순번 빈틈(삭제 의심): {}", missing.join(", ")) });
        }
    }
    for (ordinal, role, name) in &valid {
        if is_pending(name, role)? {
            problems.push(RoundProblem {
                code: PROBLEM_PENDING,
                detail: format!("산출 없음(빈 양식 그대로): {}.md", round_stem(*ordinal, role)),
            });
        }
    }
    Ok(problems)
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
    fn round_filename_formats_and_rejects() {
        assert_eq!(round_filename(1, "developer").unwrap(), "01-developer.md");
        assert_eq!(round_filename(12, "additional-reviewer").unwrap(), "12-additional-reviewer.md");
        assert_eq!(round_filename(100, "architect").unwrap(), "100-architect.md");
        assert_eq!(
            round_filename(1, "dev").unwrap_err().0,
            "라운드 역할이 아니다: 'dev' (허용: architect, developer, code-reviewer, researcher, additional-reviewer)"
        );
        assert_eq!(round_filename(0, "developer").unwrap_err().0, "라운드 순번은 1 이상의 정수여야 한다: 0");
        // 순번을 먼저 본다.
        assert_eq!(round_filename(0, "dev").unwrap_err().0, "라운드 순번은 1 이상의 정수여야 한다: 0");
        assert_eq!(require_role("code-reviewer").unwrap(), "code-reviewer");
        assert_eq!(
            require_role("x'y").unwrap_err().0,
            "라운드 역할이 아니다: \"x'y\" (허용: architect, developer, code-reviewer, researcher, additional-reviewer)"
        );
        // 만든 이름은 읽는 쪽 문법과 왕복한다.
        assert_eq!(parse_round_filename(&round_filename(7, "code-reviewer").unwrap()), Some((7, "code-reviewer".into())));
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

    fn entries(items: &[(&str, bool)]) -> Vec<(String, bool)> {
        items.iter().map(|(name, is_file)| (name.to_string(), *is_file)).collect()
    }

    fn codes(problems: &[RoundProblem]) -> Vec<&str> {
        problems.iter().map(|problem| problem.code).collect()
    }

    /// 네 코드는 서로 다른 값이다(Python `test_verify_problem_codes_are_four_distinct_values`).
    #[test]
    fn problem_codes_are_four_distinct_values() {
        let mut values = vec![PROBLEM_NAME, PROBLEM_GAP, PROBLEM_DUPLICATE, PROBLEM_PENDING];
        values.sort();
        assert_eq!(values, ["round-dup", "round-gap", "round-name", "round-pending"]);
    }

    /// 문제 순서는 이름(항목 차례) → 중복 → 빈틈 → 대기이고, 대기 판정은 (순번, 역할) 순으로 한 번씩 부른다.
    #[test]
    fn round_problems_order_and_details() {
        let items = entries(&[
            ("01-researcher.md", true),
            ("01-architect.md", true),
            ("02-developer.md", false),
            ("05-developer.md", true),
            ("notes.md", true),
            ("01-developer.md", true),
        ]);
        let mut asked: Vec<(String, String)> = Vec::new();
        let problems = round_problems(&items, |name, role| {
            asked.push((name.to_string(), role.to_string()));
            Ok::<bool, ()>(role != "researcher")
        })
        .unwrap();
        assert_eq!(
            asked,
            [("01-architect.md", "architect"), ("01-developer.md", "developer"), ("01-researcher.md", "researcher"), ("05-developer.md", "developer")]
                .map(|(name, role)| (name.to_string(), role.to_string()))
        );
        let details: Vec<(&str, &str)> = problems.iter().map(|problem| (problem.code, problem.detail.as_str())).collect();
        assert_eq!(
            details,
            [
                (PROBLEM_NAME, "라운드 파일 이름 문법 위반: 02-developer.md"),
                (PROBLEM_NAME, "라운드 파일 이름 문법 위반: notes.md"),
                (PROBLEM_DUPLICATE, "순번 중복 01: architect, developer, researcher"),
                (PROBLEM_GAP, "순번 빈틈(삭제 의심): 02, 03, 04"),
                (PROBLEM_PENDING, "산출 없음(빈 양식 그대로): 01-architect.md"),
                (PROBLEM_PENDING, "산출 없음(빈 양식 그대로): 01-developer.md"),
                (PROBLEM_PENDING, "산출 없음(빈 양식 그대로): 05-developer.md"),
            ]
        );
    }

    /// 빈틈은 1 부터 센다. 마지막 라운드가 대기여도 뒤 빈틈은 없다(Python 942). 빈 목록은 문제 0.
    #[test]
    fn round_problems_gap_counts_from_one() {
        let problems = round_problems(&entries(&[("03-architect.md", true)]), |_, _| Ok::<bool, ()>(false)).unwrap();
        assert_eq!(problems, [RoundProblem { code: PROBLEM_GAP, detail: "순번 빈틈(삭제 의심): 01, 02".into() }]);
        let pending_last = round_problems(&entries(&[("01-architect.md", true), ("02-code-reviewer.md", true)]), |_, role| {
            Ok::<bool, ()>(role == "code-reviewer")
        })
        .unwrap();
        assert_eq!(codes(&pending_last), [PROBLEM_PENDING]);
        assert!(round_problems(&[], |_, _| Ok::<bool, ()>(true)).unwrap().is_empty());
        // 대기 판정의 실패는 그대로 올린다.
        assert_eq!(round_problems(&entries(&[("01-architect.md", true)]), |_, _| Err::<bool, &str>("읽기 실패")), Err("읽기 실패"));
    }

    fn shown(ordinal: u64, role: &str, text: &str, pending: bool) -> Round {
        Round { ordinal, role: role.into(), file_name: format!("{ordinal:02}-{role}.md"), text: text.into(), pending }
    }

    /// `render_rounds_for_show`: 순번 순, 대기 표시, 빈 목록은 빈 글, 끝 줄바꿈 없는 라운드는 줄바꿈을 붙인다
    /// (Python 955, 970, 974).
    #[test]
    fn rounds_for_show_order_marker_and_newline() {
        let rendered = render_rounds_for_show(&[
            shown(2, "developer", "## 구현 보충 (developer · 2026-01-02)\n\n빈 양식\n", true),
            shown(1, "architect", "## 설계 (architect · 2026-01-03)\n\n설계 산출\n", false),
        ]);
        assert!(rendered.starts_with("--- 01-architect ---\n## 설계 (architect · 2026-01-03)"), "{rendered}");
        assert!(rendered.contains("--- 02-developer (산출 없음) ---\n"));
        assert!(rendered.find("01-architect") < rendered.find("02-developer"));
        assert_eq!(render_rounds_for_show(&[]), "");
        let unterminated = render_rounds_for_show(&[shown(1, "developer", "## 구현 보충 (developer · 2026-01-03)\n\n마지막 줄", false)]);
        assert!(unterminated.ends_with("마지막 줄\n"));
    }
}
