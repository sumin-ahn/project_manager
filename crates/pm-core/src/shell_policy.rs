//! bash 문법 명령 글 나누기 (Python `infra/process.split_command_argv` 와 `domain/shell_policy` 의 Windows 경로 구분자
//! 보호·되돌림 대응).
//!
//! POSIX `shlex.split(s)`(공백 나누기, 주석 없음)을 글자 단위로 옮겼다. 나누기 전에 drive(`C:\`)·UNC(`\\`) 절대경로의 `\` 를
//! 표시 글자(U+E000)로 바꿔 escape 로 먹히지 않게 하고, 나눈 토큰에서 표시를 `\` 로 되돌린다. 플랫폼을 보지 않는다.

use std::fmt;

/// 경로 구분자 `\` 대신 넣는 표시(Python `_SHELL_WINDOWS_PATH_SEPARATOR`).
pub const WINDOWS_PATH_SEPARATOR_MARK: char = '\u{E000}';

/// shlex 의 공백 글자(`\v`·`\f`·전각 공백은 글자다).
const SPLIT_WHITESPACE: [char; 4] = [' ', '\t', '\r', '\n'];
/// 보호 구간을 끝내는 글자(Python 정규식의 `[^ \t\r\n;&|<>"']`).
const PATH_STOP: [char; 10] = [' ', '\t', '\r', '\n', ';', '&', '|', '<', '>', '"'];
const SINGLE_QUOTE: char = '\'';
const DOUBLE_QUOTE: char = '"';
const ESCAPE: char = '\\';

/// `shlex.split` 의 실패(Python `ValueError`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitError {
    NoClosingQuotation,
    NoEscapedCharacter,
}

impl SplitError {
    pub const TYPE_NAME: &'static str = "ValueError";
}

impl fmt::Display for SplitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SplitError::NoClosingQuotation => "No closing quotation",
            SplitError::NoEscapedCharacter => "No escaped character",
        })
    }
}

impl std::error::Error for SplitError {}

fn is_word_ascii(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_path_stop(c: char) -> bool {
    PATH_STOP.contains(&c) || c == SINGLE_QUOTE
}

/// Python `_protect_shell_windows_path_separators` — 정규식 `(?<![A-Za-z0-9_])(?:[A-Za-z]:\\|\\\\)[^ \t\r\n;&|<>"']+` 를
/// 왼쪽부터 겹치지 않게 찾아 그 안의 `\` 를 표시로 바꾼다. 앞 글자 검사는 원래 글을 본다(정규식의 뒤 보기와 같다).
pub fn protect_windows_path_separators(command: &str) -> String {
    let chars: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len());
    let mut index = 0;
    while index < chars.len() {
        let previous_allows = index == 0 || !is_word_ascii(chars[index - 1]);
        let head = if !previous_allows {
            0
        } else if chars[index].is_ascii_alphabetic() && chars.get(index + 1) == Some(&':') && chars.get(index + 2) == Some(&ESCAPE) {
            3
        } else if chars[index] == ESCAPE && chars.get(index + 1) == Some(&ESCAPE) {
            2
        } else {
            0
        };
        if head > 0 {
            let mut end = index + head;
            while end < chars.len() && !is_path_stop(chars[end]) {
                end += 1;
            }
            if end > index + head {
                out.extend(chars[index..end].iter().map(|c| if *c == ESCAPE { WINDOWS_PATH_SEPARATOR_MARK } else { *c }));
                index = end;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// Python `restore_shell_windows_path_separators` — 표시를 `\` 로 되돌린다.
pub fn restore_windows_path_separators(token: &str) -> String {
    token.replace(WINDOWS_PATH_SEPARATOR_MARK, "\\")
}

/// POSIX `shlex.split(text)` — 공백 나누기, 주석 없음.
fn shlex_split(text: &str) -> Result<Vec<String>, SplitError> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut token: Option<String> = None;
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if SPLIT_WHITESPACE.contains(&c) {
            tokens.extend(token.take());
            index += 1;
            continue;
        }
        let current = token.get_or_insert_with(String::new);
        match c {
            ESCAPE => {
                let escaped = chars.get(index + 1).ok_or(SplitError::NoEscapedCharacter)?;
                current.push(*escaped);
                index += 2;
            }
            SINGLE_QUOTE => {
                let length = chars[index + 1..].iter().position(|c| *c == SINGLE_QUOTE).ok_or(SplitError::NoClosingQuotation)?;
                current.extend(&chars[index + 1..index + 1 + length]);
                index += length + 2;
            }
            DOUBLE_QUOTE => {
                index += 1;
                loop {
                    let inner = *chars.get(index).ok_or(SplitError::NoClosingQuotation)?;
                    if inner == DOUBLE_QUOTE {
                        index += 1;
                        break;
                    }
                    if inner == ESCAPE {
                        let next = *chars.get(index + 1).ok_or(SplitError::NoEscapedCharacter)?;
                        if next != DOUBLE_QUOTE && next != ESCAPE {
                            current.push(ESCAPE);
                        }
                        current.push(next);
                        index += 2;
                        continue;
                    }
                    current.push(inner);
                    index += 1;
                }
            }
            other => {
                current.push(other);
                index += 1;
            }
        }
    }
    tokens.extend(token);
    Ok(tokens)
}

/// Python `split_command_argv` — 경로 보호 → shlex 나누기 → 토큰마다 표시 되돌림.
pub fn split_command_argv(command: &str) -> Result<Vec<String>, SplitError> {
    Ok(shlex_split(&protect_windows_path_separators(command))?.iter().map(|token| restore_windows_path_separators(token)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<String> {
        split_command_argv(text).unwrap()
    }

    /// 기대값은 Python `process.split_command_argv` 실측(설계 6장)이다. 넓은 입력 대조는 `hrun_parity` 의 `split` 묶음이 한다.
    #[test]
    fn quoting_escapes_and_errors_follow_shlex() {
        assert_eq!(split("a  b\tc\nd\re"), ["a", "b", "c", "d", "e"]);
        assert_eq!(split("a '' b \"\""), ["a", "", "b", ""]);
        assert_eq!(split(r#""a\"b" "a\\b" "a\b" 'a\b'"#), [r#"a"b"#, r"a\b", r"a\b", r"a\b"]);
        assert_eq!(split("a\\\nb"), ["a\nb"]);
        assert_eq!(split("a\u{3000}b a\x0bb"), ["a\u{3000}b", "a\x0bb"]);
        assert_eq!(split("$HOME `x` a#b x;y"), ["$HOME", "`x`", "a#b", "x;y"]);
        assert!(split("").is_empty() && split("   ").is_empty());
        assert_eq!(split_command_argv("a\\"), Err(SplitError::NoEscapedCharacter));
        assert_eq!(split_command_argv("\"a\\"), Err(SplitError::NoEscapedCharacter));
        assert_eq!(split_command_argv("'unclosed"), Err(SplitError::NoClosingQuotation));
        assert_eq!(split_command_argv("\"unclosed"), Err(SplitError::NoClosingQuotation));
        assert_eq!(SplitError::NoClosingQuotation.to_string(), "No closing quotation");
        assert_eq!(SplitError::NoEscapedCharacter.to_string(), "No escaped character");
    }

    #[test]
    fn drive_and_unc_paths_keep_separators() {
        assert_eq!(split(r"C:\Users\pm\codex.exe -c pass"), [r"C:\Users\pm\codex.exe", "-c", "pass"]);
        assert_eq!(split(r#""C:\Program Files\Codex\codex.exe" --model m"#), [r"C:\Program Files\Codex\codex.exe", "--model", "m"]);
        assert_eq!(split(r"\\srv\share\codex.exe -q"), [r"\\srv\share\codex.exe", "-q"]);
        assert_eq!(split(r"git -C sp\ ace reset --ha\rd"), ["git", "-C", "sp ace", "reset", "--hard"]);
        // 앞 글자가 낱말 글자면 보호하지 않는다. 입력에 이미 있는 표시는 `\` 로 바뀐다(Python 판과 같은 모양).
        assert_eq!(split(r"xC:\a b"), ["xC:a", "b"]);
        assert_eq!(split("C:\\a\u{E000}b"), [r"C:\a\b"]);
        assert_eq!(split(r"C:\Program\ Files\x"), [r"C:\Program\", "Filesx"]);
        assert_eq!(protect_windows_path_separators(r"C:\a;D:\b"), "C:\u{E000}a;D:\u{E000}b");
        assert_eq!(restore_windows_path_separators("C:\u{E000}a"), r"C:\a");
    }
}
