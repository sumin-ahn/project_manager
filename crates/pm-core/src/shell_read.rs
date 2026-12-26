//! 셸 명령 글 판독 (Python `domain/shell_policy` 의 문법 규칙, heredoc, 줄 이음, 주석, 명령 나누기, 리다이렉션, 경로 표기,
//! 이음 판정, 판독 결과 형과 합치기). 괄호 묶음·명령 치환·백틱 속 명령 꺼내기(`nested_commands`)는 Rust 판에서 더했다(D10).
//!
//! 판독 결과로 판정하기·cd 추적은 부르는 쪽(가드)이 한다. 파일·환경을 보지 않는다.

use crate::shell_lex::{lex, LexConfig, Token, TokenKind, BASH, CMD, HEREDOC, POWERSHELL};
use crate::shell_policy::{protect_windows_path_separators, WINDOWS_PATH_SEPARATOR_MARK};
use pm_pycompat::pyfmt::{py_isspace, py_splitlines};
use std::path::PathBuf;

/// Python 정규식 `\s`(str 패턴)와 같은 글자 집합 — `str.isspace()` 가 참인 글자.
pub(crate) const PY_SPACE_CLASS: &str =
    r"\t\n\x0B\x0C\r\x1C-\x20\x{85}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}";

/// 판독 규칙 묶음 셋.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Syntax {
    Bash,
    PowerShell,
    Cmd,
}

impl Syntax {
    /// 명령에 있으면 읽기를 불확실로 두는 펼침 글자(변수·명령 치환).
    pub fn expansion_chars(self) -> &'static [char] {
        match self {
            Syntax::Bash | Syntax::Cmd => &['$', '`'],
            Syntax::PowerShell => &['$'],
        }
    }

    /// 따옴표 밖에서 다음 글자를 글자 그대로 만드는 글자(줄 이음 포함).
    pub(crate) fn escape(self) -> char {
        match self {
            Syntax::Bash => '\\',
            Syntax::PowerShell => '`',
            Syntax::Cmd => '^',
        }
    }

    fn quotes(self) -> &'static [char] {
        match self {
            Syntax::Bash | Syntax::PowerShell => &['\'', '"'],
            Syntax::Cmd => &['"'],
        }
    }

    /// 안에서 escape 글자가 통하는 따옴표.
    fn escaped_quotes(self) -> &'static [char] {
        match self {
            Syntax::Bash | Syntax::PowerShell => &['"'],
            Syntax::Cmd => &[],
        }
    }

    /// 낱말 머리에서 주석을 여는 글자(cmd 는 주석이 없다).
    fn comment(self) -> Option<char> {
        match self {
            Syntax::Bash | Syntax::PowerShell => Some('#'),
            Syntax::Cmd => None,
        }
    }

    fn lex_config(self) -> &'static LexConfig {
        match self {
            Syntax::Bash => &BASH,
            Syntax::PowerShell => &POWERSHELL,
            Syntax::Cmd => &CMD,
        }
    }

    /// 기호 낱말 → 이음 기호. cmd 의 `&` 는 `;` 로, bash 의 `|&` 는 `|` 로, case 의 가지를 끝내는 기호는 `;` 로 읽는다.
    fn operator(self, text: &str) -> Option<Operator> {
        match text {
            "&&" => Some(Operator::And),
            "||" => Some(Operator::Or),
            ";" => Some(Operator::Seq),
            "\n" => Some(Operator::Newline),
            "|" => Some(Operator::Pipe),
            "&" if self == Syntax::Cmd => Some(Operator::Seq),
            "&" => Some(Operator::Background),
            "|&" | ";;" | ";&" | ";;&" if self == Syntax::Bash => Some(if text == "|&" { Operator::Pipe } else { Operator::Seq }),
            _ => None,
        }
    }

    /// 낱말 나누기 전에 경로 구분자 `\` 를 표지 글자로 바꾸는 준비.
    fn protect(self, command: &str) -> String {
        match self {
            Syntax::Bash => protect_windows_path_separators(command),
            Syntax::PowerShell => mark_every_backslash(command),
            Syntax::Cmd => protect_cmd_text(command),
        }
    }
}

/// 어댑터가 넘기는 셸 값.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellName {
    Bash,
    PowerShell,
    Cmd,
    Unknown,
}

impl ShellName {
    /// 정해진 넷(글자 이름 차례).
    pub const ALL: [ShellName; 4] = [ShellName::Bash, ShellName::Cmd, ShellName::PowerShell, ShellName::Unknown];

    pub fn as_str(self) -> &'static str {
        match self {
            ShellName::Bash => "bash",
            ShellName::PowerShell => "powershell",
            ShellName::Cmd => "cmd",
            ShellName::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<ShellName> {
        ShellName::ALL.into_iter().find(|name| name.as_str() == text)
    }

    /// 읽을 문법. 셸을 모르면 셋으로 모두 읽어 합친다(가장 엄한 판정).
    pub fn readings(self) -> &'static [Syntax] {
        match self {
            ShellName::Bash => &[Syntax::Bash],
            ShellName::PowerShell => &[Syntax::PowerShell],
            ShellName::Cmd => &[Syntax::Cmd],
            ShellName::Unknown => &[Syntax::Bash, Syntax::PowerShell, Syntax::Cmd],
        }
    }
}

/// 명령 사이 이음 기호.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operator {
    And,
    Or,
    Seq,
    Newline,
    Pipe,
    /// 앞의 목록을 하위 셸에서 뒤로 돌린다. 앞의 `cd` 는 밖으로 퍼지지 않는다.
    Background,
}

impl Operator {
    pub fn as_str(self) -> &'static str {
        match self {
            Operator::And => "&&",
            Operator::Or => "||",
            Operator::Seq => ";",
            Operator::Newline => "\n",
            Operator::Pipe => "|",
            Operator::Background => "&",
        }
    }
}

/// 이음 기호로 나눈 명령들과 그 사이 기호(명령 수 = 기호 수 + 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segments {
    pub segments: Vec<Vec<String>>,
    pub operators: Vec<Operator>,
}

fn mark_every_backslash(command: &str) -> String {
    command.replace('\\', WINDOWS_PATH_SEPARATOR_MARK.encode_utf8(&mut [0; 4]))
}

/// cmd 읽기 준비 — 모든 `\` 를 표지로 바꾸고, 큰따옴표 밖 `^` 를 지운다(다음 글자는 남긴다, Python `("[^"]*"?)|\^(.?)`).
fn protect_cmd_text(command: &str) -> String {
    let marked: Vec<char> = mark_every_backslash(command).chars().collect();
    let mut out = String::with_capacity(command.len());
    let mut index = 0;
    while index < marked.len() {
        match marked[index] {
            '"' => {
                out.push('"');
                index += 1;
                while index < marked.len() {
                    out.push(marked[index]);
                    index += 1;
                    if marked[index - 1] == '"' {
                        break;
                    }
                }
            }
            '^' => {
                if let Some(next) = marked.get(index + 1) {
                    out.push(*next);
                }
                index += 2;
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    out
}

/// heredoc 선언 읽기: 주석을 지운 줄에서 `<<` 기호 낱말 뒤 낱말(끝말, 탭 떼기)을 모은다. `<<` 뒤에 낱말이 없거나 나누기가
/// 실패하면 불확실이다. 따옴표 친 `<<` 는 기호가 아니다(D8).
pub(crate) fn heredoc_declarations(line: &str) -> (Vec<(String, bool)>, bool) {
    let Ok(tokens) = lex(&strip_comments(line, Syntax::Bash), &HEREDOC) else { return (Vec::new(), true) };
    let mut found = Vec::new();
    let mut unknown = false;
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Punct || token.text != "<<" {
            continue;
        }
        match tokens.get(index + 1) {
            None => unknown = true,
            Some(next) => match next.text.strip_prefix('-') {
                Some(word) => found.push((word.to_string(), true)),
                None => found.push((next.text.clone(), false)),
            },
        }
    }
    (found, unknown)
}

/// 인식한 heredoc 본문을 줄바꿈 자리만 남기고 지운다. 돌려주는 값은 (남은 글, 불확실). 끝말을 다 못 만나거나 선언을 읽지
/// 못하면 불확실이다. 문법과 상관없이 bash 규칙으로 읽는다.
pub fn strip_heredoc_bodies(command: &str) -> (String, bool) {
    let mut output = String::with_capacity(command.len());
    let mut pending: std::collections::VecDeque<(String, bool)> = std::collections::VecDeque::new();
    let mut uncertain = false;
    for line in py_splitlines(command, true) {
        if let Some((word, strip_tabs)) = pending.front() {
            let mut candidate = line.trim_end_matches(['\r', '\n']);
            if *strip_tabs {
                candidate = candidate.trim_start_matches('\t');
            }
            if line.ends_with(['\n', '\r']) {
                output.push('\n');
            }
            if candidate == word {
                pending.pop_front();
            }
            continue;
        }
        let (declarations, unknown) = heredoc_declarations(line);
        uncertain |= unknown;
        output.push_str(line);
        pending.extend(declarations);
    }
    (output, uncertain || !pending.is_empty())
}

/// 따옴표 밖 escape 글자 + 줄바꿈(`\n`·`\r\n`)을 그 셸의 줄 이음으로 합친다. 따옴표 안은 그대로 둔다.
pub fn normalize_line_continuations(command: &str, syntax: Syntax) -> String {
    let chars: Vec<char> = command.chars().collect();
    let escape = syntax.escape();
    let mut output = String::with_capacity(command.len());
    let mut quote: Option<char> = None;
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if quote.is_none() && c == escape {
            if chars.get(index + 1) == Some(&'\n') {
                index += 2;
                continue;
            }
            if chars.get(index + 1) == Some(&'\r') && chars.get(index + 2) == Some(&'\n') {
                index += 3;
                continue;
            }
            // 따옴표 밖 escape 된 따옴표는 글자다. 다음 글자를 함께 건너 따옴표 상태를 열지 않는다.
            output.push(c);
            if let Some(next) = chars.get(index + 1) {
                output.push(*next);
                index += 1;
            }
            index += 1;
            continue;
        }
        output.push(c);
        if quote.is_none() && syntax.quotes().contains(&c) {
            quote = Some(c);
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_some_and(|q| syntax.escaped_quotes().contains(&q)) && c == escape {
            if let Some(next) = chars.get(index + 1) {
                output.push(*next);
                index += 1;
            }
        }
        index += 1;
    }
    output
}

/// 따옴표·escape 밖 낱말 머리의 주석을 줄바꿈은 남기고 지운다(cmd 는 주석이 없다).
pub fn strip_comments(command: &str, syntax: Syntax) -> String {
    let chars: Vec<char> = command.chars().collect();
    let escape = syntax.escape();
    let mut output = String::with_capacity(command.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut word_start = true;
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if escaped {
            output.push(c);
            escaped = false;
            word_start = false;
            index += 1;
            continue;
        }
        if let Some(q) = quote {
            output.push(c);
            if c == q {
                quote = None;
            } else if c == escape && syntax.escaped_quotes().contains(&q) {
                escaped = true;
            }
            index += 1;
            continue;
        }
        if c == escape {
            output.push(c);
            escaped = true;
            index += 1;
            continue;
        }
        if syntax.quotes().contains(&c) {
            output.push(c);
            quote = Some(c);
            word_start = false;
            index += 1;
            continue;
        }
        if Some(c) == syntax.comment() && word_start {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            if index < chars.len() {
                output.push('\n');
                index += 1;
            }
            word_start = true;
            continue;
        }
        output.push(c);
        word_start = py_isspace(c) || ";&|()".contains(c);
        index += 1;
    }
    output
}

/// 이음 기호 글자(명령 나누기에서 이 글자로만 된 기호 낱말이 이음 기호 후보다).
const SEPARATOR_CHARS: &[char] = &['&', ';', '|', '\n'];

/// 기호 낱말 하나를 이음 기호로 읽는다. 줄바꿈만이면 줄바꿈 하나, 이음 기호 뒤에 줄바꿈이 붙으면 그 이음 기호다(D4).
fn token_operator(token: &Token, syntax: Syntax) -> Option<Operator> {
    if token.text.chars().all(|c| c == '\n') {
        return Some(Operator::Newline);
    }
    syntax.operator(&token.text).or_else(|| syntax.operator(token.text.trim_end_matches('\n')))
}

/// 명령 글을 `syntax` 문법으로 명령과 이음 기호로 나눈다. 판독할 수 없으면(닫히지 않은 따옴표, 끝 escape, 표에 없는 이음
/// 기호 낱말) None. 따옴표·escape 를 거친 기호 글자는 낱말이다(D8).
pub fn shell_segments(command: &str, syntax: Syntax) -> Option<Segments> {
    let tokens = lex(&syntax.protect(&strip_comments(command, syntax)), syntax.lex_config()).ok()?;
    let mut segments = Vec::new();
    let mut operators = Vec::new();
    let mut current = Vec::new();
    for token in tokens {
        if token.kind == TokenKind::Punct {
            // PowerShell 의 명령 머리에 있는 `&` 는 뒤의 낱말을 명령으로 부른다.
            if syntax == Syntax::PowerShell && token.text == "&" && current.is_empty() {
                continue;
            }
            if let Some(operator) = token_operator(&token, syntax) {
                segments.push(std::mem::take(&mut current));
                operators.push(operator);
                continue;
            }
            if token.text.chars().all(|c| SEPARATOR_CHARS.contains(&c)) {
                return None;
            }
        }
        current.push(token.text);
    }
    segments.push(current);
    Some(Segments { segments, operators })
}

/// case 의 무늬와 함수 정의의 머리를 떼어 몸의 명령만 남긴다. 뗀 것이 있으면 참이다. 몸이 도는지는 알 수 없다.
pub fn strip_body_heads(segments: &mut [Vec<String>], syntax: Syntax) -> bool {
    if syntax != Syntax::Bash {
        return false;
    }
    let in_case = segments.iter().any(|segment| segment.first().is_some_and(|head| head == "case"));
    let mut found = in_case;
    for segment in segments {
        if let Some(at) = segment.iter().position(|word| in_case && word.ends_with(')') && !word.contains("$(")) {
            segment.drain(..=at);
        }
        // `이름() {`, `이름(){`, `function 이름 {`
        let Some(at) = segment.iter().position(|word| word == "{" || word.ends_with("){")) else { continue };
        if segment[at] != "{" || at > 0 && (segment[0] == "function" || segment[at - 1].ends_with(')')) {
            segment.drain(..=at);
            found = true;
        }
    }
    found
}

const REDIRECTION_OPERATORS: &[&str] = &["<", ">", "<<", ">>", "<<<", "<>", ">|", "<&", ">&"];

/// 리다이렉션 기호와 그 대상 낱말, 바로 앞 fd 번호(ASCII 숫자만, D2)를 걷는다. 돌려주는 값은 (남은 낱말, 리다이렉션이 있었나).
pub fn without_redirections(segment: &[String]) -> (Vec<String>, bool) {
    let mut cleaned: Vec<String> = Vec::new();
    let mut redirected = false;
    let mut index = 0;
    while index < segment.len() {
        let token = &segment[index];
        if REDIRECTION_OPERATORS.contains(&token.as_str()) {
            redirected = true;
            if cleaned.last().is_some_and(|last| is_ascii_number(last)) {
                cleaned.pop();
            }
            index += 2;
            continue;
        }
        cleaned.push(token.clone());
        index += 1;
    }
    (cleaned, redirected)
}

/// 비지 않고 ASCII 숫자로만 된 글(Python `str.isdigit` 자리, D2).
pub(crate) fn is_ascii_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// 경로 구분자 표지가 든 낱말과 drive(`C:\`)·UNC(`\\`)로 시작하는 낱말을 `/` 표기로 바꾸고 `/` 겹침을 하나로 줄인다.
pub fn normalize_path_notation(token: &str) -> String {
    let mut chars = token.chars();
    let head_drive = {
        let (a, b, c) = (chars.next(), chars.next(), chars.next());
        matches!((a, b, c), (Some(letter), Some(':'), Some('\\')) if letter.is_ascii_alphabetic())
    };
    let windows_path = token.contains(WINDOWS_PATH_SEPARATOR_MARK) || head_drive || token.starts_with("\\\\");
    if !windows_path {
        return token.to_string();
    }
    let mut out = String::with_capacity(token.len());
    for c in token.chars() {
        let c = if c == WINDOWS_PATH_SEPARATOR_MARK || c == '\\' { '/' } else { c };
        if c == '/' && out.ends_with('/') {
            continue;
        }
        out.push(c);
    }
    out
}

/// Git Bash 의 드라이브 꼴 낱말(`/c`, `/c/…`)을 `C:/…` 로 바꾼다(Python `^/([A-Za-z])(?:/|$)`, `$` 는 끝 `\n` 앞에서도 맞는다).
/// 플랫폼 판정은 부르는 쪽이 한다.
pub fn git_bash_drive_path(word: &str) -> String {
    let mut chars = word.chars();
    let (Some('/'), Some(letter)) = (chars.next(), chars.next()) else { return word.to_string() };
    if !letter.is_ascii_alphabetic() {
        return word.to_string();
    }
    let rest = chars.as_str();
    let drive = format!("{}:/", letter.to_ascii_uppercase());
    if let Some(after) = rest.strip_prefix('/') {
        return drive + after;
    }
    if rest.is_empty() || rest == "\n" {
        return drive + rest;
    }
    word.to_string()
}

/// 앞 이음 기호와 앞 명령 상태로 다음 명령이 실행되는지. 참·거짓·모름(None).
pub fn shell_check(previous: Option<Operator>, status: Option<bool>) -> Option<bool> {
    match previous {
        Some(Operator::And) => status,
        Some(Operator::Or) => status.map(|value| !value),
        _ => Some(true),
    }
}

/// 파서가 호출 좌표에 반영하지 못하는 git 대상 바꿈이 있는지 — 괄호·치환 속 `cd`·`pushd`·`popd`, 묶음 여는 낱말 뒤의 그
/// 낱말, `GIT_DIR=`·`GIT_WORK_TREE=` 가 든 낱말.
pub fn hidden_target_change(words: &[String]) -> bool {
    let mut group_opened = false;
    for word in words {
        if word.contains("GIT_DIR=") || word.contains("GIT_WORK_TREE=") {
            return true;
        }
        let name = word.trim_start_matches(['$', '(', '`']);
        if (group_opened || name.len() != word.len()) && matches!(name, "cd" | "pushd" | "popd") {
            return true;
        }
        group_opened = name.is_empty();
    }
    false
}

/// 괄호 묶음·명령 치환이 겹칠 수 있는 깊이.
pub const MAX_NESTING_DEPTH: usize = 16;

/// 괄호 묶음·명령 치환이 `MAX_NESTING_DEPTH` 보다 깊다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NestingTooDeep;

/// bash 에서 뒤에 오는 `(` 를 명령 자리로 만드는 예약어.
pub(crate) const RESERVED_WORDS: &[&str] = &["if", "then", "else", "elif", "do", "while", "until", "!", "{", "time"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    Paren,
    Backtick,
    /// PowerShell 의 `{ … }`.
    Block,
    /// PowerShell 의 `${이름}` 과 표 `@{ … }`. 닫는 글자의 짝만 맞추고 명령으로 내지 않는다.
    Braces,
}

/// 괄호 묶음·명령 치환·백틱 속 명령 글을 여는 자리 차례로 꺼낸다(모든 깊이를 펼친다, D10). 주석을 지운 글을 한 번 훑는다.
///
/// - bash: 명령 자리의 `(`, `$(`·`<(`·`>(`(큰따옴표 안 `$(` 포함), 백틱(큰따옴표 안 포함). 명령 자리는 틀 머리, 따옴표 밖
///   `;` `&` `|` 줄바꿈 뒤, 예약어 뒤다.
/// - PowerShell: 따옴표 밖 `(`(`$(`·`@(` 포함)와 `{`(`${이름}`·표 `@{ }` 제외), 큰따옴표 안 `$(`.
/// - cmd: 따옴표 밖 `(`.
///
/// 틀 안은 따옴표 상태를 새로 시작한다. 닫는 글자가 없으면 글 끝까지가 안쪽이다. 짝 없는 `)` 는 무시한다. 깊이가
/// `MAX_NESTING_DEPTH` 를 넘으면 `Err`.
pub fn nested_commands(command: &str, syntax: Syntax) -> Result<Vec<String>, NestingTooDeep> {
    let chars: Vec<char> = strip_comments(command, syntax).chars().collect();
    Ok(groups(&chars, syntax)?.into_iter().map(|(start, end)| chars[start..end].iter().collect()).collect())
}

/// 묶음 속을 비운 바깥 글과, 바로 아래 묶음들의 글.
pub fn split_groups(command: &str, syntax: Syntax) -> Result<(String, Vec<String>), NestingTooDeep> {
    let chars: Vec<char> = strip_comments(command, syntax).chars().collect();
    let (mut outer, mut inner, mut at) = (String::new(), Vec::new(), 0);
    for (start, end) in groups(&chars, syntax)? {
        // 앞 묶음 안의 것은 그 묶음을 읽을 때 나온다.
        if start < at {
            continue;
        }
        outer.extend(&chars[at..start]);
        inner.push(chars[start..end].iter().collect());
        at = end;
    }
    outer.extend(&chars[at..]);
    Ok((outer, inner))
}

/// 묶음마다 (안쪽 시작, 끝). 여는 자리 차례다.
fn groups(chars: &[char], syntax: Syntax) -> Result<Vec<(usize, usize)>, NestingTooDeep> {
    let escape = syntax.escape();
    let bash = syntax == Syntax::Bash;
    let mut found: Vec<(usize, usize)> = Vec::new();
    // (틀 종류, 안쪽 시작, 바깥 따옴표 상태)
    let mut stack: Vec<(Frame, usize, Option<char>)> = Vec::new();
    let mut quote: Option<char> = None;
    let mut at_start = true;
    let mut word = String::new();
    let mut index = 0;
    macro_rules! open {
        ($frame:expr, $start:expr) => {{
            if stack.len() >= MAX_NESTING_DEPTH {
                return Err(NestingTooDeep);
            }
            stack.push(($frame, $start, quote));
            quote = None;
            at_start = true;
            word.clear();
        }};
    }
    while index < chars.len() {
        let c = chars[index];
        let top = stack.last().map(|frame| frame.0);
        if bash && c == '`' && quote != Some('\'') {
            if top == Some(Frame::Backtick) {
                if let Some((_, start, saved)) = stack.pop() {
                    found.push((start, index));
                    quote = saved;
                }
            } else {
                open!(Frame::Backtick, index + 1);
            }
            index += 1;
            continue;
        }
        match quote {
            Some('\'') => {
                if c == '\'' {
                    if syntax == Syntax::PowerShell && chars.get(index + 1) == Some(&'\'') {
                        index += 2;
                        continue;
                    }
                    quote = None;
                }
                index += 1;
                continue;
            }
            Some(_) => {
                if c == escape && syntax != Syntax::Cmd && index + 1 < chars.len() {
                    index += 2;
                    continue;
                }
                if c == '"' {
                    quote = None;
                    index += 1;
                    continue;
                }
                if syntax != Syntax::Cmd && c == '$' && chars.get(index + 1) == Some(&'(') {
                    open!(Frame::Paren, index + 2);
                    index += 2;
                    continue;
                }
                index += 1;
                continue;
            }
            None => {}
        }
        if bash {
            if c == ' ' || c == '\t' {
                if RESERVED_WORDS.contains(&word.as_str()) {
                    at_start = true;
                }
                word.clear();
            } else if ";&|\n".contains(c) {
                at_start = true;
                word.clear();
            }
        }
        if c == escape && index + 1 < chars.len() {
            if bash {
                at_start = false;
            }
            word.push(c);
            word.push(chars[index + 1]);
            index += 2;
            continue;
        }
        if (c == '\'' && syntax != Syntax::Cmd) || c == '"' {
            if bash {
                at_start = false;
            }
            quote = Some(c);
            index += 1;
            continue;
        }
        if c == '(' {
            let opens = !bash || at_start || (index > 0 && matches!(chars[index - 1], '$' | '<' | '>'));
            if opens {
                open!(Frame::Paren, index + 1);
            }
            index += 1;
            continue;
        }
        if c == ')' {
            if top == Some(Frame::Paren) {
                if let Some((_, start, saved)) = stack.pop() {
                    found.push((start, index));
                    quote = saved;
                }
            }
            // `이름()` 과 case 의 무늬 뒤는 명령 자리다.
            if bash {
                at_start = true;
                word.clear();
            }
            index += 1;
            continue;
        }
        if syntax == Syntax::PowerShell && c == '{' {
            let named = index > 0 && matches!(chars[index - 1], '$' | '@');
            open!(if named { Frame::Braces } else { Frame::Block }, index + 1);
        } else if c == '}' && matches!(top, Some(Frame::Block | Frame::Braces)) {
            if let Some((frame, start, saved)) = stack.pop() {
                if frame == Frame::Block {
                    found.push((start, index));
                }
                quote = saved;
            }
        }
        if bash && !" \t;&|\n".contains(c) {
            if c != '$' {
                at_start = false;
            }
            word.push(c);
        }
        index += 1;
    }
    while let Some((frame, start, _)) = stack.pop() {
        if frame != Frame::Braces {
            found.push((start, chars.len()));
        }
    }
    found.sort_by_key(|(start, _)| *start);
    Ok(found)
}

/// 셸 명령 속 호출 하나의 좌표.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellGitInvocation {
    pub cwd: PathBuf,
    pub argv: Vec<String>,
    pub certain: bool,
    /// 실행 위치만의 확실성. `certain` 은 여기에 셸 펼침까지 없어야 참이다. `pm` 호출에서는 `certain` 이면서 그 낱말이 명령 자리에 있을
    /// 때만 참이다(`grep pm README` 의 `pm` 은 자료다).
    pub target_repo_certain: bool,
}

/// 한 문법으로 읽은 결과.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ShellParseResult {
    pub invocations: Vec<ShellGitInvocation>,
    pub engine_invocations: Vec<ShellGitInvocation>,
    /// 파일 삭제·이동 호출(직접·간접 실행).
    pub removal_invocations: Vec<ShellGitInvocation>,
    /// 실제로 도는 명령들. 위치와 조건을 보지 않는다.
    pub runs: Vec<Vec<String>>,
}

/// 같은 명령을 여러 문법으로 읽은 결과를 합친다. 첫 읽기는 그대로 두고 뒤 읽기에서 새로 나온 것만 처음 나온 차례로 잇는다.
pub fn merge_shell_readings(first: ShellParseResult, later: Vec<ShellParseResult>) -> ShellParseResult {
    fn join<T: PartialEq>(kept: &mut Vec<T>, more: Vec<T>) {
        for item in more {
            if !kept.contains(&item) {
                kept.push(item);
            }
        }
    }
    let mut merged = first;
    for reading in later {
        join(&mut merged.invocations, reading.invocations);
        join(&mut merged.engine_invocations, reading.engine_invocations);
        join(&mut merged.removal_invocations, reading.removal_invocations);
        join(&mut merged.runs, reading.runs);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn segments(command: &str, syntax: Syntax) -> Option<(Vec<Vec<String>>, Vec<&'static str>)> {
        shell_segments(command, syntax).map(|read| (read.segments, read.operators.iter().map(|operator| operator.as_str()).collect()))
    }

    fn parts(groups: &[&[&str]]) -> Vec<Vec<String>> {
        groups.iter().map(|group| strings(group)).collect()
    }

    fn call(argv: &[&str]) -> ShellGitInvocation {
        ShellGitInvocation { cwd: PathBuf::from("/r"), argv: strings(argv), certain: true, target_repo_certain: true }
    }

    /// 기대값은 CPython 3.12 에서 Python 판 함수를 부른 실측이다. 다른 곳은 D 번호를 적었다. 넓은 대조는 `shell_parity` 의
    /// `read` 묶음이다.
    #[test]
    fn reading_rules_follow_python() {
        use Syntax::{Bash, Cmd, PowerShell};
        // heredoc: 본문은 줄바꿈 자리만 남는다. 줄 나누기는 str.splitlines 라 U+2028 도 줄 끝이고, 끝말은 `\r\n` 만 뗀다.
        assert_eq!(strip_heredoc_bodies("cat <<EOF\ngit reset --hard\nEOF\ngit status"), ("cat <<EOF\n\n\ngit status".into(), false));
        assert_eq!(strip_heredoc_bodies("cat <<EOF\u{2028}x\u{2028}EOF\u{2028}git reset --hard"), ("cat <<EOF\u{2028}git reset --hard".into(), false));
        assert_eq!(strip_heredoc_bodies("cat <<-EOF\n\tgit reset --hard\n\tEOF\ngit status"), ("cat <<-EOF\n\n\ngit status".into(), false));
        assert_eq!(strip_heredoc_bodies("cat <<EOF <<END\na\nEOF\nb\nEND\ngit reset --hard"), ("cat <<EOF <<END\n\n\n\n\ngit reset --hard".into(), false));
        assert_eq!(strip_heredoc_bodies("cat <<EOF\r\nx\r\nEOF\r\ngit st"), ("cat <<EOF\r\n\n\ngit st".into(), false));
        assert_eq!(strip_heredoc_bodies("cat <<EOF\ngit reset --hard"), ("cat <<EOF\n".into(), true));
        assert_eq!(strip_heredoc_bodies("x <<"), ("x <<".into(), true));
        // D8: 따옴표 친 `<<` 는 heredoc 이 아니다(Python 은 둘째 줄을 본문으로 지우고 불확실로 둔다).
        assert_eq!(strip_heredoc_bodies("echo \"<<\" EOF\ngit reset --hard"), ("echo \"<<\" EOF\ngit reset --hard".into(), false));

        // 줄 이음: 문법마다 escape 글자가 다르고, 따옴표 안은 그대로다.
        assert_eq!(normalize_line_continuations("git status \\\r\n reset", Bash), "git status  reset");
        assert_eq!(normalize_line_continuations("git \\\n  reset --hard", Bash), "git   reset --hard");
        assert_eq!(normalize_line_continuations("git status `\n| cat", PowerShell), "git status | cat");
        assert_eq!(normalize_line_continuations("git status ^\n| findstr x", Cmd), "git status | findstr x");
        assert_eq!(normalize_line_continuations("git commit -m \"a\\\nb\"", Bash), "git commit -m \"a\\\nb\"");
        assert_eq!(normalize_line_continuations("a\\'b 'c\\\nd'", Bash), "a\\'b 'c\\\nd'");
        assert_eq!(normalize_line_continuations("x\\", Bash), "x\\");

        // 명령 나누기.
        let seq = |a: &[&str], b: &[&str], op: &'static str| Some((parts(&[a, b]), vec![op]));
        for syntax in [Bash, PowerShell, Cmd] {
            assert_eq!(segments("git status; git reset --hard", syntax), seq(&["git", "status"], &["git", "reset", "--hard"], ";"));
            assert_eq!(segments("git status\n\ngit reset --hard", syntax), seq(&["git", "status"], &["git", "reset", "--hard"], "\n"));
            assert_eq!(segments("git log 2>&1 | head -5", syntax), seq(&["git", "log", "2", ">&", "1"], &["head", "-5"], "|"));
            assert_eq!(segments("git -C C:\\work\\slot reset --hard", syntax), Some((parts(&[&["git", "-C", "C:\u{E000}work\u{E000}slot", "reset", "--hard"]]), vec![])));
            // D4: 이음 기호 뒤 줄바꿈은 그 이음 기호다(Python 은 판독 불가).
            assert_eq!(segments("git status;\ngit reset --hard", syntax), seq(&["git", "status"], &["git", "reset", "--hard"], ";"));
            assert_eq!(segments("git status &&\n\ngit reset --hard", syntax), seq(&["git", "status"], &["git", "reset", "--hard"], "&&"));
            assert_eq!(segments("git status\n;git reset --hard", syntax), None);
            // D8: 따옴표 친 `;` 는 명령을 나누지 않는다(Python 은 `[echo] ; [git reset --hard]`).
            assert_eq!(segments("echo \";\" git reset --hard", syntax), Some((parts(&[&["echo", ";", "git", "reset", "--hard"]]), vec![])));
        }
        for syntax in [PowerShell, Cmd] {
            assert_eq!(segments("git status ;; git reset --hard", syntax), None);
            assert_eq!(segments("git status |& cat", syntax), None);
        }
        assert_eq!(segments("a) x ;; b) y", Bash), seq(&["a)", "x"], &["b)", "y"], ";"));
        assert_eq!(segments("git status |& cat", Bash), seq(&["git", "status"], &["cat"], "|"));
        assert_eq!(segments("git status &", Bash), seq(&["git", "status"], &[], "&"));
        assert_eq!(segments("git status &", PowerShell), seq(&["git", "status"], &[], "&"));
        assert_eq!(segments("a; & git status", PowerShell), seq(&["a"], &["git", "status"], ";"));
        assert_eq!(segments("git status &", Cmd), seq(&["git", "status"], &[], ";"));
        assert_eq!(segments("git status & git reset --hard", Cmd), seq(&["git", "status"], &["git", "reset", "--hard"], ";"));
        assert_eq!(segments("git status &\n", Bash), seq(&["git", "status"], &[], "&"));
        assert_eq!(segments("a #b\nc", Bash), seq(&["a"], &["c"], "\n"));
        assert_eq!(segments("a #b\nc", Cmd), seq(&["a", "#b"], &["c"], "\n"));
        assert_eq!(segments("x ^& y", Bash), seq(&["x", "^"], &["y"], "&"));
        assert_eq!(segments("x ^& y", Cmd), seq(&["x"], &["y"], ";"));
        assert_eq!(segments("git commit -m \"unclosed", Bash), None);

        // 리다이렉션: D2 — fd 번호는 ASCII 숫자만(Python 은 `²` 도 지운다).
        assert_eq!(without_redirections(&strings(&["git", "log", "²", ">", "out", "2", ">&", "1"])), (strings(&["git", "log", "²"]), true));
        assert_eq!(without_redirections(&strings(&["git", "status", ">"])), (strings(&["git", "status"]), true));
        assert_eq!(without_redirections(&strings(&["a", "b"])), (strings(&["a", "b"]), false));

        // 경로 표기와 Git Bash 드라이브 꼴(Python 시험 `test_git_bash_drive_path_rewrites_only_drive_words` 포함).
        assert_eq!(normalize_path_notation("C:\\a\\\\b"), "C:/a/b");
        assert_eq!(normalize_path_notation("\u{E000}x\u{E000}\u{E000}y"), "/x/y");
        assert_eq!(normalize_path_notation("a\\b"), "a\\b");
        assert_eq!(normalize_path_notation("\\\\srv\\s"), "/srv/s");
        assert_eq!(normalize_path_notation("c:/x"), "c:/x");
        assert_eq!(git_bash_drive_path("/c/Users/x"), "C:/Users/x");
        assert_eq!(git_bash_drive_path("/D"), "D:/");
        for word in ["/tmp/x", "/cc/x", "c/x", "-C", "/c\n\n", "/é/x"] {
            assert_eq!(git_bash_drive_path(word), word);
        }
        assert_eq!(git_bash_drive_path("/c\n"), "C:/\n");

        // 이음 판정과 숨은 대상 바꿈.
        let checks: Vec<Option<bool>> = [None, Some(Operator::Seq), Some(Operator::Newline), Some(Operator::Pipe), Some(Operator::And), Some(Operator::Or)]
            .into_iter()
            .flat_map(|operator| [Some(true), Some(false), None].map(move |status| shell_check(operator, status)))
            .collect();
        let t = Some(true);
        assert_eq!(checks, [t, t, t, t, t, t, t, t, t, t, t, t, t, Some(false), None, Some(false), t, None]);
        for (words, expected) in [(&["(cd", "x"][..], true), (&["$(pushd", "x)"], true), (&["`popd`"], false), (&["(", "cd"], true), (&["export", "GIT_DIR=/x"], true), (&["echo", "cd"], false), (&["(sl", "x"], false)] {
            assert_eq!(hidden_target_change(&strings(words)), expected, "{words:?}");
        }

        // 셸 이름과 문법.
        assert_eq!(ShellName::parse("unknown").map(ShellName::readings), Some(&[Bash, PowerShell, Cmd][..]));
        assert_eq!([ShellName::parse(""), ShellName::parse("zsh"), ShellName::parse("Bash")], [None, None, None]);
        assert_eq!(Syntax::PowerShell.expansion_chars(), ['$']);

        // 합치기: 첫 읽기 그대로, 뒤 읽기의 새 호출만 처음 나온 차례로.
        let first = ShellParseResult { invocations: vec![call(&["git", "a"]), call(&["git", "a"])], ..Default::default() };
        let second = ShellParseResult { invocations: vec![call(&["git", "b"]), call(&["git", "a"]), call(&["git", "b"])], ..Default::default() };
        let third = ShellParseResult { removal_invocations: vec![call(&["rm", "x"])], ..Default::default() };
        let merged = merge_shell_readings(first, vec![second, third]);
        assert_eq!(merged.invocations, [call(&["git", "a"]), call(&["git", "a"]), call(&["git", "b"])]);
        assert_eq!(merged.removal_invocations, [call(&["rm", "x"])]);
    }

    /// D10 규칙: 설계 표 12-2 의 모든 행(bash), 문법별 차이, 깊이 상한.
    #[test]
    fn nested_commands_take_out_grouped_and_substituted_text() {
        use Syntax::{Bash, Cmd, PowerShell};
        let bash = |command: &str| nested_commands(command, Bash).unwrap();
        assert_eq!(bash("(cd work/code_1 && git reset --hard)"), ["cd work/code_1 && git reset --hard"]);
        assert_eq!(bash("( git reset --hard )"), [" git reset --hard "]);
        assert_eq!(bash("echo a; (git reset --hard)"), ["git reset --hard"]);
        assert_eq!(bash("if (git reset --hard); then :; fi"), ["git reset --hard"]);
        assert_eq!(bash("echo $(git reset --hard)"), ["git reset --hard"]);
        assert_eq!(bash("x=$(git reset --hard); echo $x"), ["git reset --hard"]);
        assert_eq!(bash("echo \"$(git branch -D main)\""), ["git branch -D main"]);
        assert_eq!(bash("echo `git reset --hard`"), ["git reset --hard"]);
        // 백틱 안도 펼친다(깊이 2).
        assert_eq!(bash("echo `echo $(git reset --hard)`"), ["echo $(git reset --hard)", "git reset --hard"]);
        assert_eq!(bash("diff <(git stash drop) x"), ["git stash drop"]);
        assert_eq!(bash("(rm -rf work/code_1)"), ["rm -rf work/code_1"]);
        assert_eq!(bash("echo $( (git reset --hard) )"), [" (git reset --hard) ", "git reset --hard"]);
        assert_eq!(bash("(git status"), ["git status"], "닫히지 않으면 글 끝까지");
        for quiet in [
            "git commit -m \"fix (scope)\"",
            "echo \"(git reset --hard)\"",
            "echo '(git reset --hard)'",
            "echo '$(git reset --hard)'",
            "echo '`git reset --hard`'",
            "git log --format='%H (%an)'",
            "echo \\(git reset --hard\\)",
            "git status # (git reset --hard)",
            "f() { git status; }",
            "arr=(git reset --hard)",
            "[[ $x =~ (rm|git) ]]",
            "rm -rf !(keep)",
            "a)",
        ] {
            assert!(bash(quiet).is_empty(), "{quiet:?}: {:?}", bash(quiet));
        }
        assert_eq!(bash("git commit -m \"$(cat msg.txt)\""), ["cat msg.txt"]);
        // PowerShell 은 따옴표 밖 `(` 를 모두, 큰따옴표 안은 `$(` 만. cmd 는 작은따옴표가 없다.
        assert_eq!(nested_commands("echo `git reset --hard`", PowerShell).unwrap(), Vec::<String>::new());
        assert_eq!(nested_commands("arr=(git reset --hard)", PowerShell).unwrap(), ["git reset --hard"]);
        assert_eq!(nested_commands("echo '(x)' \"$(git reset --hard)\" 'a''(b)'", PowerShell).unwrap(), ["git reset --hard"]);
        assert_eq!(nested_commands("echo '(git reset --hard)'", Cmd).unwrap(), ["git reset --hard"]);
        assert_eq!(nested_commands("echo \"$(git reset --hard)\"", Cmd).unwrap(), Vec::<String>::new());
        assert_eq!(nested_commands("if exist x (git reset --hard)", Cmd).unwrap(), ["git reset --hard"]);
        // PowerShell 의 `{ }`. 변수 `${x}` 와 표 `@{ }` 는 명령이 아니다.
        let powershell = |command: &str| nested_commands(command, PowerShell).unwrap();
        assert_eq!(powershell("if (Test-Path x) { git clean -fd }"), ["Test-Path x", " git clean -fd "]);
        assert_eq!(powershell("1..2 | ForEach-Object { git clean -fd }"), [" git clean -fd "]);
        assert_eq!(powershell("ls | % {if ($_) {git clean -fd}}"), ["if ($_) {git clean -fd}", "$_", "git clean -fd"]);
        assert_eq!(powershell("try { a } catch { b"), [" a ", " b"], "닫히지 않으면 글 끝까지");
        assert_eq!(powershell("{ \"x}\"; 'y}'; ${z}; @{ k = 1 }; a }"), [" \"x}\"; 'y}'; ${z}; @{ k = 1 }; a "]);
        for quiet in ["echo '{ git clean }'", "echo \"{ git clean }\"", "echo ${git}", "$t = @{ git = 1 }", "echo `{git`}", "a }"] {
            assert!(powershell(quiet).is_empty(), "{quiet:?}: {:?}", powershell(quiet));
        }
        assert!(nested_commands("{ git clean }", Cmd).unwrap().is_empty() && bash("{ git clean; }").is_empty());
        assert_eq!(nested_commands(&"{".repeat(17), PowerShell), Err(NestingTooDeep));
        // 바깥 글에는 묶음 속이 없고, 묶음 속의 묶음은 그 묶음의 글에 남는다.
        let split = |command: &str, syntax| split_groups(command, syntax).unwrap();
        assert_eq!(split("(cd a && (git add .)); echo $(date) \"x\"", Bash), ("(); echo $() \"x\"".to_string(), vec!["cd a && (git add .)".to_string(), "date".to_string()]));
        assert_eq!(split("if (Test-Path b) { rm b } ${x}", PowerShell), ("if () {} ${x}".to_string(), vec!["Test-Path b".to_string(), " rm b ".to_string()]));
        // 깊이: 16 은 받고 17 은 오류. 매우 긴 글과 아무 글자도 panic 없이 끝난다.
        let deep = |n: usize| format!("{}x{}", "$(".repeat(n), ")".repeat(n));
        assert_eq!(nested_commands(&deep(16), Bash).map(|found| found.len()), Ok(16));
        assert_eq!(nested_commands(&deep(17), Bash), Err(NestingTooDeep));
        assert_eq!(nested_commands(&"(".repeat(17), Cmd), Err(NestingTooDeep));
        for syntax in [Bash, PowerShell, Cmd] {
            let _ = nested_commands(&"`$('\"\\^)é\u{3000}".repeat(500), syntax);
            assert_eq!(nested_commands("", syntax), Ok(Vec::new()));
        }
    }
}
