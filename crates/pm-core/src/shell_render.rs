//! 명령 줄 인용 (Python `shlex.quote`·`shlex.join`·`subprocess.list2cmdline`).

/// `shlex.quote` 가 인용하지 않는 글자(영숫자 밖).
const SHLEX_SAFE_PUNCTUATION: &[char] = &['_', '@', '%', '+', '=', ':', ',', '.', '/', '-'];

/// Python `shlex.quote`.
pub fn shlex_quote(text: &str) -> String {
    if text.is_empty() {
        return "''".into();
    }
    if text.chars().all(|c| c.is_ascii_alphanumeric() || SHLEX_SAFE_PUNCTUATION.contains(&c)) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

/// Python `shlex.join`.
pub fn shlex_join(argv: &[&str]) -> String {
    argv.iter().map(|token| shlex_quote(token)).collect::<Vec<_>>().join(" ")
}

/// Python `subprocess.list2cmdline` — 공백·탭·빈 토큰은 큰따옴표로 감싸고, 큰따옴표 앞 역사선은 두 배와 `\"`, 감싼 토큰 끝 역사선도
/// 두 배다.
pub fn list2cmdline(argv: &[&str]) -> String {
    let mut result = String::new();
    for (index, token) in argv.iter().enumerate() {
        if index > 0 {
            result.push(' ');
        }
        let quote = token.is_empty() || token.contains(' ') || token.contains('\t');
        if quote {
            result.push('"');
        }
        let mut backslashes = 0usize;
        for c in token.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    result.push_str(&"\\".repeat(backslashes * 2));
                    backslashes = 0;
                    result.push_str("\\\"");
                }
                other => {
                    result.push_str(&"\\".repeat(backslashes));
                    backslashes = 0;
                    result.push(other);
                }
            }
        }
        result.push_str(&"\\".repeat(backslashes));
        if quote {
            result.push_str(&"\\".repeat(backslashes));
            result.push('"');
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shlex_quote_follows_python() {
        assert_eq!(shlex_quote(""), "''");
        assert_eq!(shlex_quote("tickets/open/T-1.md"), "tickets/open/T-1.md");
        assert_eq!(shlex_quote("a b"), "'a b'");
        assert_eq!(shlex_quote("it's"), "'it'\"'\"'s'");
        assert_eq!(shlex_quote("~x"), "'~x'");
        assert_eq!(shlex_quote("한글"), "'한글'");
        assert_eq!(shlex_join(&["git", "-C", "/w/it's"]), "git -C '/w/it'\"'\"'s'");
    }

    /// list2cmdline: 빈 토큰, 공백, 큰따옴표 앞 역사선 두 배, 감싼 토큰의 끝 역사선 두 배, 감싸지 않은 끝 역사선은 그대로.
    #[test]
    fn list2cmdline_follows_python_backslash_rules() {
        assert_eq!(list2cmdline(&[""]), "\"\"");
        assert_eq!(list2cmdline(&["a b", "c"]), "\"a b\" c");
        assert_eq!(list2cmdline(&["a\\\"b"]), "a\\\\\\\"b");
        assert_eq!(list2cmdline(&["C:\\x y\\"]), "\"C:\\x y\\\\\"");
        assert_eq!(list2cmdline(&["C:\\x\\"]), "C:\\x\\");
        assert_eq!(list2cmdline(&["a\tb"]), "\"a\tb\"");
    }
}
