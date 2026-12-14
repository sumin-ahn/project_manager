//! 셸 글 낱말 나누기 (Python `shlex.shlex(posix=True, punctuation_chars=…)` + `whitespace_split=True` + `commenters=""` 대응).
//!
//! 상태 기계(공백, 낱말, 기호, 따옴표, escape)를 글자 단위로 옮겼다. 설정 다섯은 셸 문법 셋(명령 나누기), heredoc 선언 읽기,
//! POSIX 나누기(`shlex.split`)다. 낱말마다 기호 상태에서 낸 것인지(`Punct`)를 함께 낸다(따옴표·escape 를 거친 기호 글자는
//! 기호가 아니다, 설계 D8).

use crate::shell_policy::SplitError;

/// 낱말 종류. 기호 상태에서 낸 낱말만 `Punct` 다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Word,
    Punct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    pub kind: TokenKind,
}

/// 낱말 나누기 설정(shlex 의 `whitespace`·`punctuation_chars`·`escape`·`quotes`·`escapedquotes`).
#[derive(Debug)]
pub struct LexConfig {
    pub whitespace: &'static [char],
    pub punctuation: &'static [char],
    pub escape: Option<char>,
    pub quotes: &'static [char],
    pub escaped_quotes: &'static [char],
}

/// 명령 나누기의 공백(따옴표 밖 줄바꿈은 기호다).
const COMMAND_WHITESPACE: &[char] = &[' ', '\t', '\r'];
/// 명령 나누기의 기호: 이음 기호 글자와 리다이렉션 글자.
const COMMAND_PUNCTUATION: &[char] = &['&', ';', '|', '\n', '<', '>'];
const BOTH_QUOTES: &[char] = &['\'', '"'];
const DOUBLE_QUOTE_ONLY: &[char] = &['"'];

pub const BASH: LexConfig = LexConfig {
    whitespace: COMMAND_WHITESPACE,
    punctuation: COMMAND_PUNCTUATION,
    escape: Some('\\'),
    quotes: BOTH_QUOTES,
    escaped_quotes: DOUBLE_QUOTE_ONLY,
};

pub const POWERSHELL: LexConfig = LexConfig {
    whitespace: COMMAND_WHITESPACE,
    punctuation: COMMAND_PUNCTUATION,
    escape: Some('`'),
    quotes: BOTH_QUOTES,
    escaped_quotes: DOUBLE_QUOTE_ONLY,
};

/// cmd 는 작은따옴표가 없고 escape(`^`)는 준비 단계에서 지운다.
pub const CMD: LexConfig =
    LexConfig { whitespace: COMMAND_WHITESPACE, punctuation: COMMAND_PUNCTUATION, escape: None, quotes: DOUBLE_QUOTE_ONLY, escaped_quotes: &[] };

/// heredoc 선언 읽기(`<<` 뒤 낱말을 끝말로 모은다).
pub const HEREDOC: LexConfig = LexConfig {
    whitespace: &[' ', '\t', '\r', '\n'],
    punctuation: &['<', '>'],
    escape: Some('\\'),
    quotes: BOTH_QUOTES,
    escaped_quotes: DOUBLE_QUOTE_ONLY,
};

/// `shlex.split(text)` — 기호 없음, 줄바꿈은 공백.
pub const POSIX_SPLIT: LexConfig = LexConfig {
    whitespace: &[' ', '\t', '\r', '\n'],
    punctuation: &[],
    escape: Some('\\'),
    quotes: BOTH_QUOTES,
    escaped_quotes: DOUBLE_QUOTE_ONLY,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Space,
    Word,
    Punct,
    Quote(char),
    /// escape 글자를 읽은 뒤. 안은 돌아갈 곳(따옴표면 그 글자, 아니면 None = 낱말).
    Escape { escape: char, back: Option<char> },
    End,
}

/// 글을 낱말로 나눈다. 닫히지 않은 따옴표와 끝 escape 는 Python 과 같은 오류다.
pub fn lex(text: &str, config: &LexConfig) -> Result<Vec<Token>, SplitError> {
    let chars: Vec<char> = text.chars().collect();
    let is_escape = |c: char| config.escape == Some(c);
    let mut index = 0usize;
    let mut pushback: Option<char> = None;
    let mut state = State::Space;
    let mut tokens = Vec::new();
    loop {
        let mut token = String::new();
        let mut quoted = false;
        let mut punct = false;
        loop {
            let next = match pushback.take() {
                Some(c) => Some(c),
                None => {
                    let c = chars.get(index).copied();
                    index += usize::from(c.is_some());
                    c
                }
            };
            match state {
                State::End => {
                    token.clear();
                    break;
                }
                State::Space => {
                    let Some(c) = next else {
                        state = State::End;
                        break;
                    };
                    if config.whitespace.contains(&c) {
                        if !token.is_empty() || quoted {
                            break;
                        }
                    } else if is_escape(c) {
                        state = State::Escape { escape: c, back: None };
                    } else if config.punctuation.contains(&c) {
                        token.push(c);
                        punct = true;
                        state = State::Punct;
                    } else if config.quotes.contains(&c) {
                        state = State::Quote(c);
                    } else {
                        token.push(c);
                        state = State::Word;
                    }
                }
                State::Quote(quote) => {
                    quoted = true;
                    let c = next.ok_or(SplitError::NoClosingQuotation)?;
                    if c == quote {
                        state = State::Word;
                    } else if is_escape(c) && config.escaped_quotes.contains(&quote) {
                        state = State::Escape { escape: c, back: Some(quote) };
                    } else {
                        token.push(c);
                    }
                }
                State::Escape { escape, back } => {
                    let c = next.ok_or(SplitError::NoEscapedCharacter)?;
                    if let Some(quote) = back {
                        if c != escape && c != quote {
                            token.push(escape);
                        }
                    }
                    token.push(c);
                    state = match back {
                        Some(quote) => State::Quote(quote),
                        None => State::Word,
                    };
                }
                State::Word | State::Punct => {
                    let Some(c) = next else {
                        state = State::End;
                        break;
                    };
                    if config.whitespace.contains(&c) {
                        state = State::Space;
                        if !token.is_empty() || quoted {
                            break;
                        }
                    } else if state == State::Punct {
                        if config.punctuation.contains(&c) {
                            token.push(c);
                        } else {
                            pushback = Some(c);
                            state = State::Space;
                            break;
                        }
                    } else if config.quotes.contains(&c) {
                        state = State::Quote(c);
                    } else if is_escape(c) {
                        state = State::Escape { escape: c, back: None };
                    } else if !config.punctuation.contains(&c) {
                        token.push(c);
                    } else {
                        pushback = Some(c);
                        state = State::Space;
                        if !token.is_empty() || quoted {
                            break;
                        }
                    }
                }
            }
        }
        if !quoted && token.is_empty() {
            return Ok(tokens);
        }
        tokens.push(Token { text: token, kind: if punct { TokenKind::Punct } else { TokenKind::Word } });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str, config: &LexConfig) -> Vec<(String, TokenKind)> {
        lex(text, config).unwrap().into_iter().map(|token| (token.text, token.kind)).collect()
    }

    fn texts(text: &str, config: &LexConfig) -> Vec<String> {
        lex(text, config).unwrap().into_iter().map(|token| token.text).collect()
    }

    /// 기대값은 CPython 3.12 `shlex` 실측(설계 16장). 넓은 대조는 `shell_parity` 의 `lex` 묶음(설정 다섯 × 무작위 글).
    #[test]
    fn states_follow_shlex_and_mark_punctuation() {
        use TokenKind::{Punct, Word};
        let w = |s: &str| (s.to_string(), Word);
        let p = |s: &str| (s.to_string(), Punct);
        assert_eq!(words("a;;b", &BASH), [w("a"), p(";;"), w("b")]);
        assert_eq!(words(r#""a\"b""#, &BASH), [w("a\"b")]);
        assert_eq!(words("''", &BASH), [w("")]);
        assert_eq!(words("a''b", &BASH), [w("ab")]);
        // 기호 상태에서 따옴표를 만나면 기호 낱말을 끝낸다. 따옴표 친 `;` 는 낱말이다(D8).
        assert_eq!(words(";\"a\"", &BASH), [p(";"), w("a")]);
        assert_eq!(words("echo \";\" x", &BASH), [w("echo"), w(";"), w("x")]);
        assert_eq!(words("a\\;b", &BASH), [w("a;b")]);
        assert_eq!(words("<<-EOF", &HEREDOC), [p("<<"), w("-EOF")]);
        assert_eq!(words("a<<<b", &BASH), [w("a"), p("<<<"), w("b")]);
        assert_eq!(words("a;\nb", &BASH), [w("a"), p(";\n"), w("b")]);
        assert_eq!(words("x 2>&1|y", &BASH), [w("x"), w("2"), p(">&"), w("1"), p("|"), w("y")]);
        // PowerShell escape 는 백틱, cmd 는 escape 가 없고 작은따옴표가 글자다.
        assert_eq!(texts("a`;b \"x`\"y\"", &POWERSHELL), ["a;b", "x\"y"]);
        assert_eq!(texts("a\\b 'c d' \"e^f\"", &CMD), ["a\\b", "'c", "d'", "e^f"]);
        // 큰따옴표 안 escape 는 escape·따옴표 글자 앞에서만 먹는다.
        assert_eq!(texts(r#""a\b" "a\\b" 'a\b'"#, &BASH), [r"a\b", r"a\b", r"a\b"]);
        // 공백 설정: 명령 나누기는 줄바꿈이 기호, POSIX 나누기·heredoc 은 공백이다. `\v`·전각 공백은 글자다.
        assert_eq!(texts("a\nb", &POSIX_SPLIT), ["a", "b"]);
        assert_eq!(texts("a\nb", &HEREDOC), ["a", "b"]);
        assert_eq!(texts("a\u{3000}b a\x0bb", &BASH), ["a\u{3000}b", "a\x0bb"]);
        assert_eq!(texts("x;y a<b", &POSIX_SPLIT), ["x;y", "a<b"]);
        assert!(lex("", &BASH).unwrap().is_empty() && lex(" \t", &BASH).unwrap().is_empty());
        // 오류 둘: 닫히지 않은 따옴표, 끝 escape(따옴표 안 포함). 끝 역슬래시는 따옴표 오류가 아니다.
        assert_eq!(lex("a 'b", &BASH), Err(SplitError::NoClosingQuotation));
        assert_eq!(lex("a\\", &BASH), Err(SplitError::NoEscapedCharacter));
        assert_eq!(lex("\"a\\", &POSIX_SPLIT), Err(SplitError::NoEscapedCharacter));
        assert_eq!(texts("a\\", &CMD), ["a\\"]);
    }
}
