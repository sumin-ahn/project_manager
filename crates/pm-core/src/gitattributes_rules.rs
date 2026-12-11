//! `.gitattributes` 판독 규칙 (Python `domain/gitattributes_rules.py`).
//!
//! 패턴 일치(부정·디렉터리 접미 포함)와 경로별 `merge` 속성 해소, areas.md `merge=union` 선언 판정. 판정은 파일 내용으로만
//! 하고 git 을 부르지 않는다. git 의 slash anchoring 과 `*`·`**` 의미의 보수적 부분집합이며, 확실히 해석하지 못하는 패턴은
//! 거짓(중복 보강 쪽)으로 둔다.

use pm_pycompat::pyfmt::{py_isspace, py_splitlines, py_strip};

/// git 내장 union merge 드라이버 이름.
pub const AREAS_UNION_DRIVER: &str = "union";
/// board git 의 `.gitattributes` 기준 areas.md 경로 표기.
pub const BOARD_AREAS_ATTR_TARGETS: [&str; 2] = ["areas.md", "/areas.md"];
/// 루트 `.gitattributes` 기준 areas.md 경로 표기(인라인 구성).
pub const INLINE_AREAS_ATTR_TARGETS: [&str; 2] = [".project_manager/areas.md", "/.project_manager/areas.md"];

/// Python `str.split()` — 공백(`str.isspace`)으로 가르고 빈 조각은 버린다.
pub fn py_split_whitespace(text: &str) -> Vec<&str> {
    text.split(py_isspace).filter(|field| !field.is_empty()).collect()
}

/// `_gitattributes_positive_pattern_matches` — 부정 없는 패턴을 확실히 해석할 수 있을 때만 일치로 본다.
fn positive_pattern_matches(pattern: &str, targets: &[&str]) -> bool {
    let anchored = pattern.starts_with('/');
    let pat = if anchored { &pattern[1..] } else { pattern };
    // 디렉터리 패턴·escape·문자 클래스는 이 보수적 부분집합 밖이다.
    if pat.is_empty() || pat.ends_with('/') || pat.chars().any(|c| matches!(c, '\\' | '[' | ']')) {
        return false;
    }
    let has_slash = anchored || pat.contains('/');
    let chars: Vec<char> = pat.chars().collect();
    let mut regex = String::from("^(?:");
    let mut index = 0;
    while index < chars.len() {
        let char = chars[index];
        if char == '*' && index + 1 < chars.len() && chars[index + 1] == '*' {
            let boundary_before = index == 0 || chars[index - 1] == '/';
            let after = index + 2;
            if !boundary_before || (after < chars.len() && chars[after] != '/') {
                return false;
            }
            if after < chars.len() {
                regex.push_str("(?:.*/)?");
                index = after + 1;
            } else {
                regex.push_str(".*");
                index = after;
            }
        } else if char == '*' {
            regex.push_str("[^/]*");
            index += 1;
        } else if char == '?' {
            regex.push_str("[^/]");
            index += 1;
        } else {
            regex.push_str(&regex::escape(&char.to_string()));
            index += 1;
        }
    }
    regex.push_str(")$");
    // 조각은 고정 꼴과 escape 한 글자뿐이라 만들기가 실패하지 않는다.
    let compiled = regex::Regex::new(&regex).expect("escape 한 glob 정규식");
    targets.iter().any(|target| {
        let candidate = target.trim_start_matches('/');
        let subject = if has_slash { candidate } else { candidate.rsplit('/').next().unwrap_or(candidate) };
        compiled.is_match(subject)
    })
}

/// `_gitattributes_pattern_matches` — 선행 `!` 부정은 거짓.
pub fn gitattributes_pattern_matches(pattern: &str, targets: &[&str]) -> bool {
    !pattern.starts_with('!') && positive_pattern_matches(pattern, targets)
}

/// 판정에 쓰는 줄의 필드 — 빈 줄·`#` 시작 줄·필드에 `#` 이 섞인 줄(git 이 줄 전체를 무시)은 None.
pub fn attribute_fields(raw: &str) -> Option<Vec<&str>> {
    let line = py_strip(raw);
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let fields = py_split_whitespace(line);
    if fields.iter().any(|field| field.contains('#')) {
        return None;
    }
    Some(fields)
}

/// `_gitattributes_merge_attr` — 대상 경로에 걸린 마지막 merge 속성 값(`"union"`·다른 드라이버·`""`·None).
pub fn gitattributes_merge_attr(text: &str, targets: &[&str]) -> Option<String> {
    let mut found: Option<String> = None;
    for raw in py_splitlines(text, false) {
        let Some(fields) = attribute_fields(raw) else { continue };
        let pattern = fields[0];
        if pattern.starts_with('!') {
            found = None;
            continue;
        }
        if !gitattributes_pattern_matches(pattern, targets) {
            continue;
        }
        for attr in &fields[1..] {
            if let Some(value) = attr.strip_prefix("merge=") {
                found = Some(value.to_string());
            } else if matches!(*attr, "merge" | "-merge" | "!merge") {
                found = Some(String::new());
            }
        }
    }
    found
}

/// `_areas_union_declared`.
pub fn areas_union_declared(text: &str, targets: &[&str]) -> bool {
    gitattributes_merge_attr(text, targets).as_deref() == Some(AREAS_UNION_DRIVER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_follow_git_slash_rules() {
        assert!(gitattributes_pattern_matches("areas.md", &BOARD_AREAS_ATTR_TARGETS));
        assert!(gitattributes_pattern_matches("/areas.md", &BOARD_AREAS_ATTR_TARGETS));
        assert!(gitattributes_pattern_matches("*.md", &["tickets/open/T-1.md"]));
        assert!(!gitattributes_pattern_matches("tickets/*.md", &["tickets/open/T-1.md"]));
        assert!(gitattributes_pattern_matches("tickets/**/*.md", &["tickets/open/T-1.md"]));
        assert!(!gitattributes_pattern_matches("!areas.md", &BOARD_AREAS_ATTR_TARGETS));
        assert!(!gitattributes_pattern_matches("a[b].md", &["ab.md"]));
    }

    #[test]
    fn last_merge_declaration_wins() {
        assert!(areas_union_declared("areas.md merge=union\n", &BOARD_AREAS_ATTR_TARGETS));
        assert!(!areas_union_declared("areas.md merge=union\n*.md -merge\n", &BOARD_AREAS_ATTR_TARGETS));
        assert!(!areas_union_declared("areas.md merge=union # x\n", &BOARD_AREAS_ATTR_TARGETS));
    }
}
