//! `pathlib.Path.glob(<한 마디 패턴>)` 의 이름 대조 (`fnmatch.translate`) — 숨은 파일도 맞는다.
//!
//! 문자 클래스 `[...]` 는 범위·부정(`!`)까지만 옮겼다(파이썬의 `-` 조각 처리·집합 연산 이스케이프는 없다).

use regex::RegexBuilder;

pub fn translate(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::from("^(?s:");
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                while i < chars.len() && chars[i] == '*' {
                    i += 1;
                }
                out.push_str(".*");
            }
            '?' => out.push('.'),
            '[' => {
                let mut j = i;
                if j < chars.len() && chars[j] == '!' {
                    j += 1;
                }
                if j < chars.len() && chars[j] == ']' {
                    j += 1;
                }
                while j < chars.len() && chars[j] != ']' {
                    j += 1;
                }
                if j >= chars.len() {
                    out.push_str("\\[");
                } else {
                    let stuff: String = chars[i..j].iter().collect();
                    i = j + 1;
                    let stuff = stuff.replace('\\', "\\\\");
                    if stuff.is_empty() {
                        out.push_str("[^\\s\\S]");
                    } else if stuff == "!" {
                        out.push('.');
                    } else if let Some(rest) = stuff.strip_prefix('!') {
                        out.push_str(&format!("[^{}]", rest.replace('[', "\\[")));
                    } else {
                        out.push_str(&format!("[{}]", stuff.replace('[', "\\[").replace('^', "\\^")));
                    }
                }
            }
            other => out.push_str(&regex::escape(&other.to_string())),
        }
    }
    out.push_str(")$");
    out
}

/// 한 디렉터리에서 패턴에 맞는 항목 이름 (디렉터리 읽기 순서 그대로). 디렉터리가 없으면 빈 목록.
pub fn glob_names(dir: &std::path::Path, pattern: &str) -> Vec<String> {
    let re = RegexBuilder::new(&translate(pattern)).case_insensitive(cfg!(windows)).build();
    let Ok(re) = re else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| re.is_match(name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translate_like_fnmatch() {
        let m = |p: &str, s: &str| regex::Regex::new(&translate(p)).unwrap().is_match(s);
        assert!(m("T-*.md", "T-0001-x.md"));
        assert!(!m("T-*.md", "T-0001-x.mdx"));
        assert!(m("T-0001-*.md", "T-0001-.md"));
        assert!(m("T-?1-*.md", "T-01-a.md"));
        assert!(m("T-[0-9]1-*.md", "T-01-a.md"));
        assert!(!m("T-[!0-9]1-*.md", "T-01-a.md"));
        assert!(m("a.b", "a.b") && !m("a.b", "axb"));
    }
}
