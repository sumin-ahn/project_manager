//! Python 원본의 import 구문 읽기 (Python `app/tier_signals._shared_tool_code` 의 `ast.walk` 몫).
//!
//! Python 3.11 어휘 규칙의 작은 토큰 읽기다: 주석, 접두 붙은 홑·세 따옴표 글(f-글은 일반 글), 역슬래시 줄 잇기, 괄호 깊이,
//! 식별자 경계. `import` 와 `from` 은 예약어라 글·주석 밖의 `import` 토큰은 모두 import 문이다. `from` 은 뒤가 점들과 점 이름,
//! `import` 로 이어질 때만 import 문이다(`yield from`·`raise … from` 은 아님). 모든 깊이(함수 안, `if`·`try` 안)의 문을 센다.

use std::collections::BTreeSet;
use std::fmt;

/// 엔진 패키지 이름(`ticket_rules._ENGINE_PACKAGE`).
pub const ENGINE_PACKAGE: &str = crate::ticket_rules::ENGINE_PACKAGE;

/// 한 파일에서 모은 것 — 가져가는 이름(마지막 마디)과 엔진 패키지 안 대상(`pm_engine/x/y.py` 의 마디 목록).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ImportScan {
    pub names: BTreeSet<String>,
    pub engine_targets: BTreeSet<Vec<String>>,
}

/// 읽지 못한 원본 — 줄 번호(1부터)와 사유.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportScanError {
    pub line: usize,
    pub reason: &'static str,
}

impl fmt::Display for ImportScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}행: {}", self.line, self.reason)
    }
}

const IMPORT_KEYWORD: &str = "import";
const FROM_KEYWORD: &str = "from";
const AS_KEYWORD: &str = "as";

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    Op(char),
    /// 문의 끝(괄호 밖 줄바꿈, `;`).
    End,
    /// 수·글 등 import 해석에 쓰지 않는 토큰.
    Other,
}

/// 글 접두로 쓸 수 있는 낱말(대소문자 무관): r, b, u, f 와 rb, br, fr, rf.
fn is_string_prefix(word: &str) -> bool {
    matches!(word.to_ascii_lowercase().as_str(), "r" | "b" | "u" | "f" | "rb" | "br" | "fr" | "rf")
}

fn is_name_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_name_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric() || matches!(c, '\u{300}'..='\u{36f}')
}

struct Lexer<'a> {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    depth: usize,
    /// 가장 바깥 열린 괄호의 줄(파일 끝까지 닫히지 않았을 때의 줄 번호).
    open_line: usize,
    tokens: Vec<Tok>,
    _source: &'a str,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Lexer<'a> {
        Lexer { chars: source.chars().collect(), pos: 0, line: 1, depth: 0, open_line: 0, tokens: Vec::new(), _source: source }
    }

    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    /// 줄바꿈 하나(`\r\n`·`\r`·`\n`)의 길이, 줄바꿈이 아니면 0.
    fn newline_len(&self, at: usize) -> usize {
        match self.chars.get(at) {
            Some('\n') => 1,
            Some('\r') => if self.chars.get(at + 1) == Some(&'\n') { 2 } else { 1 },
            _ => 0,
        }
    }

    fn end_statement(&mut self) {
        if self.tokens.last().is_some_and(|tok| *tok != Tok::End) {
            self.tokens.push(Tok::End);
        }
    }

    /// 글 하나를 읽는다(`self.pos` 가 여는 따옴표). 세 따옴표는 파일 끝까지, 홑따옴표는 줄 끝까지(역슬래시 줄 잇기 제외).
    fn string(&mut self) -> Result<(), ImportScanError> {
        let start_line = self.line;
        let quote = self.chars[self.pos];
        let triple = self.peek(1) == Some(quote) && self.peek(2) == Some(quote);
        self.pos += if triple { 3 } else { 1 };
        loop {
            let Some(c) = self.peek(0) else {
                let reason = if triple { "닫히지 않은 세 따옴표 글" } else { "닫히지 않은 홑따옴표 글" };
                return Err(ImportScanError { line: start_line, reason });
            };
            if c == '\\' {
                let after = self.newline_len(self.pos + 1);
                if after > 0 {
                    self.pos += 1 + after;
                    self.line += 1;
                } else {
                    self.pos += if self.peek(1).is_some() { 2 } else { 1 };
                }
                continue;
            }
            let newline = self.newline_len(self.pos);
            if newline > 0 {
                if !triple {
                    return Err(ImportScanError { line: start_line, reason: "닫히지 않은 홑따옴표 글" });
                }
                self.pos += newline;
                self.line += 1;
                continue;
            }
            if c == quote && (!triple || (self.peek(1) == Some(quote) && self.peek(2) == Some(quote))) {
                self.pos += if triple { 3 } else { 1 };
                self.tokens.push(Tok::Other);
                return Ok(());
            }
            self.pos += 1;
        }
    }

    fn run(mut self) -> Result<Vec<Tok>, ImportScanError> {
        while let Some(c) = self.peek(0) {
            let newline = self.newline_len(self.pos);
            if newline > 0 {
                self.pos += newline;
                self.line += 1;
                if self.depth == 0 {
                    self.end_statement();
                }
                continue;
            }
            match c {
                '#' => {
                    while self.peek(0).is_some() && self.newline_len(self.pos) == 0 {
                        self.pos += 1;
                    }
                }
                '\\' if self.newline_len(self.pos + 1) > 0 => {
                    self.pos += 1 + self.newline_len(self.pos + 1);
                    self.line += 1;
                }
                '\'' | '"' => self.string()?,
                '(' | '[' | '{' => {
                    if self.depth == 0 {
                        self.open_line = self.line;
                    }
                    self.depth += 1;
                    self.tokens.push(Tok::Op(c));
                    self.pos += 1;
                }
                ')' | ']' | '}' => {
                    self.depth = self.depth.saturating_sub(1);
                    self.tokens.push(Tok::Op(c));
                    self.pos += 1;
                }
                ';' if self.depth == 0 => {
                    self.end_statement();
                    self.pos += 1;
                }
                c if is_name_start(c) => {
                    let start = self.pos;
                    while self.peek(0).is_some_and(is_name_continue) {
                        self.pos += 1;
                    }
                    let word: String = self.chars[start..self.pos].iter().collect();
                    if is_string_prefix(&word) && matches!(self.peek(0), Some('\'' | '"')) {
                        self.string()?;
                    } else {
                        self.tokens.push(Tok::Name(word));
                    }
                }
                c if c.is_ascii_digit() => {
                    while self.peek(0).is_some_and(|d| d.is_ascii_alphanumeric() || d == '_' || d == '.') {
                        self.pos += 1;
                    }
                    self.tokens.push(Tok::Other);
                }
                c if c.is_whitespace() => self.pos += 1,
                other => {
                    self.tokens.push(Tok::Op(other));
                    self.pos += 1;
                }
            }
        }
        if self.depth > 0 {
            return Err(ImportScanError { line: self.open_line, reason: "파일 끝까지 닫히지 않은 괄호" });
        }
        self.tokens.push(Tok::End);
        Ok(self.tokens)
    }
}

/// 점으로 이은 이름(`a.b.c`)을 `at` 에서 읽는다 — (마디 목록, 다음 자리). 이름이 없으면 빈 목록.
fn dotted_name(tokens: &[Tok], mut at: usize) -> (Vec<String>, usize) {
    let mut parts = Vec::new();
    while let Some(Tok::Name(name)) = tokens.get(at) {
        if name == IMPORT_KEYWORD {
            break;
        }
        parts.push(name.clone());
        at += 1;
        if tokens.get(at) == Some(&Tok::Op('.')) && matches!(tokens.get(at + 1), Some(Tok::Name(_))) {
            at += 1;
        } else {
            break;
        }
    }
    (parts, at)
}

/// `from` 뒤: 점들, 점 이름, `import` 가 이어지면 (수준, 모듈 마디, `import` 다음 자리).
fn from_head(tokens: &[Tok], at: usize) -> Option<(usize, Vec<String>, usize)> {
    let mut level = 0;
    let mut at = at;
    while tokens.get(at) == Some(&Tok::Op('.')) {
        level += 1;
        at += 1;
    }
    let (module, after) = dotted_name(tokens, at);
    if (level == 0 && module.is_empty()) || tokens.get(after) != Some(&Tok::Name(IMPORT_KEYWORD.into())) {
        return None;
    }
    Some((level, module, after + 1))
}

/// `import` 이름 목록 — `이름 [as 이름]` 을 쉼표로 잇는다(괄호·끝 쉼표·`*` 받음). 이름마다 원래 이름(점 이름의 마디)을 낸다.
fn import_names(tokens: &[Tok], mut at: usize) -> Vec<Vec<String>> {
    let mut names = Vec::new();
    loop {
        match tokens.get(at) {
            Some(Tok::Op('(' | ')' | ',')) => at += 1,
            Some(Tok::Op('*')) => {
                names.push(vec!["*".to_string()]);
                at += 1;
            }
            Some(Tok::Name(_)) => {
                let (parts, after) = dotted_name(tokens, at);
                at = after;
                names.push(parts);
                if tokens.get(at) == Some(&Tok::Name(AS_KEYWORD.into())) {
                    at += 2;
                }
            }
            _ => return names,
        }
    }
}

/// 원본 글의 import 를 모은다.
pub fn scan_imports(source: &str) -> Result<ImportScan, ImportScanError> {
    let tokens = Lexer::new(source).run()?;
    let mut scan = ImportScan::default();
    let mut at = 0;
    while at < tokens.len() {
        match &tokens[at] {
            Tok::Name(word) if word == FROM_KEYWORD => {
                let Some((level, module, after)) = from_head(&tokens, at + 1) else {
                    at += 1;
                    continue;
                };
                let aliases = import_names(&tokens, after);
                if module.first().map(String::as_str) == Some(ENGINE_PACKAGE) {
                    for alias in aliases {
                        let mut target = module.clone();
                        target.push(format!("{}.py", alias.join(".")));
                        scan.engine_targets.insert(target);
                    }
                } else if let Some(last) = module.last() {
                    scan.names.insert(last.clone());
                } else if level > 0 {
                    scan.names.extend(aliases.into_iter().filter_map(|alias| alias.last().cloned()));
                }
                at = after;
            }
            Tok::Name(word) if word == IMPORT_KEYWORD => {
                let aliases = import_names(&tokens, at + 1);
                scan.names.extend(aliases.into_iter().filter_map(|alias| alias.last().cloned()));
                at += 1;
            }
            _ => at += 1,
        }
    }
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(source: &str) -> Vec<String> {
        scan_imports(source).unwrap().names.into_iter().collect()
    }

    #[test]
    fn statements_anywhere_and_words_in_strings_are_not_imports() {
        let source = "import a.b as c, d\nfrom .. import e\nfrom .f import g\ndef h():\n    if x: import i\n\
                      s = 'import j'\n# import k\nt = \"\"\"\nimport l\n\"\"\"\nyield from m\nraise X from n\nfrom __future__ import annotations\n";
        assert_eq!(names(source), ["__future__", "b", "d", "e", "f", "i"]);
    }

    #[test]
    fn engine_targets_and_parentheses() {
        let scan = scan_imports("from pm_engine.app import (\n    x,\n    y as z,\n)\nfrom pm_engine import w\n").unwrap();
        let targets: Vec<Vec<String>> = scan.engine_targets.into_iter().collect();
        assert_eq!(
            targets,
            [vec!["pm_engine".to_string(), "app".into(), "x.py".into()], vec!["pm_engine".into(), "app".into(), "y.py".into()], vec!["pm_engine".into(), "w.py".into()]]
        );
        assert!(scan.names.is_empty());
    }

    #[test]
    fn unclosed_text_and_brackets_are_errors() {
        assert_eq!(scan_imports("x = 'abc\nimport y\n").unwrap_err(), ImportScanError { line: 1, reason: "닫히지 않은 홑따옴표 글" });
        assert_eq!(scan_imports("a\nx = \"\"\"abc\n").unwrap_err().line, 2);
        assert_eq!(scan_imports("f(\n1,\n").unwrap_err().reason, "파일 끝까지 닫히지 않은 괄호");
        assert_eq!(names("x = 'a\\\nimport b'\nimport c;import d\n"), ["c", "d"]);
        assert_eq!(names("x = rb'\\'import q'\nf'{import_}'\n"), Vec::<String>::new());
    }
}
