//! Python `fnmatch.translate` — 셸 패턴을 정규식으로 (`^(?s:…)$` 꼴, Rust `regex` 용).
//!
//! 문자 클래스 `[...]` 는 범위·부정(`!`)까지만 옮겼다(파이썬의 `-` 조각 처리·집합 연산 이스케이프는 없다).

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
        // 출하 glob 꼴: `*`·`**` 는 `/` 도 넘는다, 문자 클래스가 안 닫히면 글자 `[`, 줄바꿈도 맞는다(`(?s:`).
        assert!(m("templates/**", "templates/a/b.md") && !m("templates/**", "templates"));
        assert!(m("**/CLAUDE.md", "templates/x/CLAUDE.md") && !m("**/CLAUDE.md", "CLAUDE.md"));
        assert!(m(".project_manager/tools/*", ".project_manager/tools/a/b.py"));
        assert!(m("pm-*.sh", "pm-x.sh") && !m("pm-*.sh", "xpm-x.sh"));
        assert!(m("a[b", "a[b") && !m("a[b", "ab"));
        assert!(m("a*", "a\nb"));
        assert_eq!(translate("a.b*"), "^(?s:a\\.b.*)$");
    }
}
