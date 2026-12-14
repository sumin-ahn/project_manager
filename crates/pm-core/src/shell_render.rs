//! 안내 명령 렌더 (Python `infra/harness/delegate_env.py` 의 `render_shell_token`·`render_shell_command` 와 그 도우미, `shlex.quote`·
//! `shlex.join`·`subprocess.list2cmdline`).
//!
//! 안내 명령은 사람이 붙여 넣어 실제로 실행하는 줄이라 실행 셸의 인용 규칙을 따른다. POSIX 는 `shlex`, Windows 는 argv 규칙
//! (`list2cmdline`)에 셸 메타문자 인용을 더하고, cmd.exe 와 PowerShell 양쪽에서 같은 뜻으로 읽힐 평문이 없으면 PowerShell
//! `-EncodedCommand`(UTF-16LE base64) 줄과 검토용 디코드 줄을 낸다. OS 는 인자로 받는다(`platform` 의 판정 규칙).

use crate::platform::Os;

/// argv 규칙에는 인용이 필요 없어도 셸이 먼저 읽는 문자(큰따옴표로 감싸면 cmd.exe·PowerShell 모두 글자로 읽는다).
const WINDOWS_SHELL_METACHARACTERS: &[char] = &['&', '|', '<', '>', '^', '(', ')'];
/// 어느 인용으로도 cmd.exe 와 PowerShell 양쪽에서 글자로 만들 수 없는 문자(cmd `%VAR%`, PowerShell `$`·백틱).
const WINDOWS_UNQUOTABLE_CHARACTERS: &[char] = &['%', '$', '`', '\'', '\r', '\n'];
/// PowerShell 인자 자리에서 인용 없이 그대로 읽히는 토큰 글자(그 밖은 작은따옴표 글).
const POWERSHELL_BARE_PUNCTUATION: &[char] = &['_', '%', '+', '=', ':', '.', '/', '\\', '-'];
/// `shlex.quote` 가 인용하지 않는 글자(영숫자 밖).
const SHLEX_SAFE_PUNCTUATION: &[char] = &['_', '@', '%', '+', '=', ':', ',', '.', '/', '-'];
const ENCODED_COMMAND_PREFIX: &str = "powershell.exe -NoProfile -NonInteractive -EncodedCommand ";
const ENCODED_COMMAND_DECODED_LABEL: &str = "    PowerShell 디코드(검토용·복사는 위 인코딩본): ";
const BASE64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const BASE64_PAD: char = '=';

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

/// `_windows_argv_token` — argv 규칙으로 토큰 하나. 규칙이 이미 인용했으면 그 글, 셸 메타문자가 있으면 큰따옴표(끝 역사선 두 배).
fn windows_argv_token(token: &str) -> String {
    let rendered = list2cmdline(&[token]);
    if rendered != token {
        return rendered;
    }
    if token.contains(WINDOWS_SHELL_METACHARACTERS) {
        let trailing = token.len() - token.trim_end_matches('\\').len();
        return format!("\"{token}{}\"", "\\".repeat(trailing));
    }
    token.to_string()
}

/// `_powershell_literal` — 맨 토큰이면 그대로, 아니면 작은따옴표 글(안의 `'` 는 둘).
fn powershell_literal(token: &str) -> String {
    let bare = !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || POWERSHELL_BARE_PUNCTUATION.contains(&c));
    if bare {
        return token.to_string();
    }
    format!("'{}'", token.replace('\'', "''"))
}

/// 표준 글자표·`=` 채움 base64(RFC 4648).
fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(BASE64_ALPHABET[((n >> (18 - 6 * index)) & 0x3f) as usize] as char);
            } else {
                out.push(BASE64_PAD);
            }
        }
    }
    out
}

/// `_windows_encoded_command` — PowerShell 인자로 렌더한 `& …` 를 UTF-16LE base64 로 감싼 줄과 검토용 디코드 줄.
fn windows_encoded_command(tokens: &[&str]) -> String {
    let script = format!("& {}", tokens.iter().map(|token| powershell_literal(token)).collect::<Vec<_>>().join(" "));
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!("{ENCODED_COMMAND_PREFIX}{}\n{ENCODED_COMMAND_DECODED_LABEL}{script}", base64_encode(&utf16))
}

/// `_windows_command_is_paste_safe` — 평문 한 줄이 cmd.exe 와 PowerShell 양쪽에 그대로 붙여 넣어지는가.
fn windows_command_is_paste_safe(tokens: &[&str]) -> bool {
    if tokens.iter().any(|token| token.contains(WINDOWS_UNQUOTABLE_CHARACTERS)) {
        return false;
    }
    tokens.first().is_none_or(|first| windows_argv_token(first) == *first)
}

/// `render_shell_token` — 이미 조립된 명령의 한 자리를 실행 셸 규칙으로 채운다.
pub fn render_shell_token(os: Os, value: &str) -> String {
    match os {
        Os::Windows => windows_argv_token(value),
        Os::Other => shlex_quote(value),
    }
}

/// `render_shell_command` — 안내 명령 한 줄. POSIX 는 `shlex.join`, Windows 는 평문(argv 규칙 + 메타문자 인용) 또는
/// EncodedCommand 두 줄. `&&` 체이닝을 만들지 않는다.
pub fn render_shell_command(os: Os, argv: &[&str]) -> String {
    match os {
        Os::Other => shlex_join(argv),
        Os::Windows if !windows_command_is_paste_safe(argv) => windows_encoded_command(argv),
        Os::Windows => argv.iter().map(|token| windows_argv_token(token)).collect::<Vec<_>>().join(" "),
    }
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

    /// base64 채움 0·1·2.
    #[test]
    fn base64_padding_follows_rfc4648() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
    }

    /// 설계 6.6절 측정 사례: 작은따옴표 경로는 EncodedCommand(UTF-16LE), 메타문자는 큰따옴표, 끝 역사선은 두 배.
    #[test]
    fn windows_render_matches_measured_cases() {
        let encoded = render_shell_command(Os::Windows, &["git", "-C", "/w/it's", "rev-parse", "HEAD"]);
        assert_eq!(
            encoded,
            "powershell.exe -NoProfile -NonInteractive -EncodedCommand \
             JgAgAGcAaQB0ACAALQBDACAAJwAvAHcALwBpAHQAJwAnAHMAJwAgAHIAZQB2AC0AcABhAHIAcwBlACAASABFAEEARAA=\n    \
             PowerShell 디코드(검토용·복사는 위 인코딩본): & git -C '/w/it''s' rev-parse HEAD"
        );
        assert_eq!(render_shell_token(Os::Windows, "C:\\a&b"), "\"C:\\a&b\"");
        assert_eq!(render_shell_token(Os::Windows, "C:\\x\\y(1)\\"), "\"C:\\x\\y(1)\\\\\"");
        assert_eq!(render_shell_command(Os::Windows, &["git", "-C", "C:\\w", "status"]), "git -C C:\\w status");
        assert_eq!(render_shell_command(Os::Other, &["git", "-C", "/w/it's"]), "git -C '/w/it'\"'\"'s'");
        assert_eq!(render_shell_token(Os::Other, "/w/a b"), "'/w/a b'");
        // 인용이 붙는 첫 토큰은 평문이 없다.
        assert!(render_shell_command(Os::Windows, &["C:\\Program Files\\git.exe", "x"]).starts_with(ENCODED_COMMAND_PREFIX));
        assert_eq!(render_shell_command(Os::Windows, &[]), "");
    }
}
