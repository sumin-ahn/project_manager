//! 셸 명령 하나의 명령 낱말 찾기 (Python `domain/shell_policy` 의 감싸는 명령·간접 실행·git 낱말·미확장 변수·엔진 호출).
//!
//! 명령 이름은 경로 마지막 마디를 소문자로 접고 끝 `.exe` 하나를 뗀 이름으로 비교한다(D7). 엔진 호출 표지는 이름이 `pm` 인
//! 낱말이다(Python 판의 `.project_manager/tools/<이름>.py` 에서 모양 바뀜). 파일·환경을 보지 않고 OS 는 인자로 받는다.

use crate::platform::Os;
use crate::session_rules::{project_wide_name, PM_NAME};
use crate::shell_read::{is_ascii_number, shell_segments, Syntax, RESERVED_WORDS};
use crate::shell_removal::indirect_words;
use regex::Regex;
use std::sync::LazyLock;

/// 인자 글을 셸·명령으로 다시 실행하는 명령(PowerShell·cmd 실행 파일 셋은 Rust 판에서 더했다, PM 확인 2). `script`, `tmux`, `screen`, `su`, `flock`
/// 은 받은 글을 다른 터미널이나 셸에서 돌린다.
const INDIRECT_EXECUTORS: &[&str] =
    &["sh", "bash", "zsh", "dash", "ksh", "fish", "eval", "xargs", "find", "alias", "watch", "parallel", "cmd", "powershell", "pwsh", "script", "tmux", "screen", "su", "flock", "invoke-expression", "iex", "start-process"];
/// 그 가운데 글을 sh 문법으로 돌리는 것.
const TEXT_EXECUTORS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "eval", "script", "tmux", "screen", "su", "flock"];
/// `find` 에서 뒤의 낱말을 명령으로 돌리는 동작.
const FIND_ACTIONS: &[&str] = &["-exec", "-execdir", "-ok", "-okdir"];
/// `xargs` 의 값을 따로 받는 옵션.
const XARGS_VALUE_OPTIONS: &[&str] = &["-a", "-d", "-E", "-I", "-L", "-n", "-P", "-s"];

/// 실행을 감싸는 명령.
pub(crate) const COMMAND_WRAPPERS: &[&str] = &["env", "command", "exec", "nohup", "nice", "timeout", "sudo"];

/// 엔진 호출 표지 이름.
pub const ENGINE_COMMAND_NAME: &str = "pm";

static INLINE_CODE_INTERPRETER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:python(?:\d+(?:\.\d+)*)?|py|node|perl|ruby)$").expect("상수 정규식"));
static INLINE_CODE_OPTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[A-Za-z]*[ceE]$").expect("상수 정규식"));
static NICE_ADJUSTMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-\d+$").expect("상수 정규식"));
static SHELL_PARAMETER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$(?:\{[^}\r\n]+\}|[A-Za-z_][A-Za-z0-9_]*|[0-9]+|[@*#?$!_-])").expect("상수 정규식"));

/// Python `Path(word).name` 의 경로 마지막 마디. Windows 는 ntpath 규칙(`/`·`\` 구분, drive·UNC 머리), 다른 OS 는 `/` 구분.
/// `.` 마디는 버린다.
fn path_name(word: &str, os: Os) -> String {
    if os != Os::Windows {
        return word.split('/').rev().find(|part| !part.is_empty() && *part != ".").unwrap_or("").to_string();
    }
    let path = word.replace('/', "\\");
    let relative = windows_relative_part(&path);
    relative.split('\\').rev().find(|part| !part.is_empty() && *part != ".").unwrap_or("").to_string()
}

/// ntpath `splitroot` 의 뿌리 뒤 부분(drive·UNC 머리를 뗀 나머지).
fn windows_relative_part(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.first() == Some(&b'\\') {
        if bytes.get(1) != Some(&b'\\') {
            return &path[1..];
        }
        let start = if path.get(..8).is_some_and(|head| head.eq_ignore_ascii_case("\\\\?\\UNC\\")) { 8 } else { 2 };
        let Some(first) = path.get(start..).and_then(|rest| rest.find('\\')).map(|at| at + start) else { return "" };
        let Some(second) = path[first + 1..].find('\\').map(|at| at + first + 1) else { return "" };
        return &path[second + 1..];
    }
    let mut chars = path.char_indices();
    match (chars.next(), chars.next()) {
        (Some(_), Some((colon_at, ':'))) => {
            let rest = &path[colon_at + 1..];
            rest.strip_prefix('\\').unwrap_or(rest)
        }
        _ => path,
    }
}

/// 명령 이름 — 경로 마지막 마디를 소문자로 접고 끝 `.exe` 하나를 뗀다(D7: Windows·PowerShell·cmd 의 이름은 대소문자를 가리지
/// 않는다).
pub fn command_name(word: &str, os: Os) -> String {
    let name = path_name(word, os).to_lowercase();
    match name.strip_suffix(".exe") {
        Some(stem) => stem.to_string(),
        None => name,
    }
}

/// `이름=값` 꼴의 환경 변수 앞붙임 낱말(이름은 ASCII 글자·밑줄로 시작, ASCII 글자·숫자·밑줄).
pub(crate) fn is_assignment(value: &str) -> bool {
    let Some((name, _)) = value.split_once('=') else { return false };
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn sets_git_target(value: &str) -> bool {
    value.starts_with("GIT_WORK_TREE=") || value.starts_with("GIT_DIR=")
}

/// 뒤의 낱말을 명령으로 돌리는 낱말인가 — 감싸는 명령과 셸의 예약어.
fn runs_next_word(name: &str) -> bool {
    PREFIX_COMMANDS.contains(&name) || RESERVED_WORDS.contains(&name)
}

/// 앞붙임·감싸는 명령·옵션·숫자 낱말을 걷은 명령 낱말 자리(값 받는 옵션 뒤 값에서 멈춘다).
pub fn command_word_index(values: &[String], os: Os) -> usize {
    values
        .iter()
        .position(|value| {
            !(is_assignment(value) || COMMAND_WRAPPERS.contains(&command_name(value, os).as_str()) || PREFIX_COMMANDS.contains(&command_name(value, os).as_str()) || value.starts_with('-') || is_ascii_number(value))
        })
        .unwrap_or(values.len())
}

/// 명령 낱말이 인자를 셸·코드로 다시 실행하는 명령이면 (접은 이름, 인자). 인라인 코드 해석기는 `-c`·`-e` 꼴 옵션이 있을 때만.
pub fn indirect_executor(values: &[String], index: usize, os: Os) -> Option<(String, Vec<String>)> {
    let name = command_name(values.get(index)?, os);
    let arguments: Vec<String> = values[index + 1..].to_vec();
    let inline_code = INLINE_CODE_INTERPRETER.is_match(&name) && arguments.iter().any(|value| INLINE_CODE_OPTION.is_match(value));
    (INDIRECT_EXECUTORS.contains(&name.as_str()) || inline_code).then_some((name, arguments))
}

/// 감싸는 명령을 걷은 git 명령 낱말 자리와 확실성.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellGitCommand {
    pub index: usize,
    pub certain: bool,
    /// 앞붙임 `GIT_DIR=`·`GIT_WORK_TREE=` 로 대상을 덮어쓴다.
    pub target_repo_env_override: bool,
}

/// 간단 명령의 명령 자리를 풀어 git 낱말을 찾는다. 지원하는 감싸는 명령 문법은 정확히 걷고, 모르는 옵션 뒤의 git 후보는 실행
/// 여부가 불명확하므로 `certain` 거짓으로 낸다. 일반 명령 인자 속 `git` 은 자료다(None).
pub fn shell_git_command(segment: &[String], os: Os) -> Option<ShellGitCommand> {
    let values = segment;
    let is_git = |value: &String| command_name(value, os) == "git";
    let uncertain_git = |start: usize, override_: bool| -> Option<ShellGitCommand> {
        (start..values.len()).find(|candidate| is_git(&values[*candidate])).map(|index| ShellGitCommand {
            index,
            certain: false,
            target_repo_env_override: override_,
        })
    };
    let mut index = 0;
    let mut override_ = false;
    while index < values.len() && is_assignment(&values[index]) {
        override_ |= sets_git_target(&values[index]);
        index += 1;
    }
    while index < values.len() {
        if is_git(&values[index]) {
            return Some(ShellGitCommand { index, certain: true, target_repo_env_override: override_ });
        }
        match command_name(&values[index], os).as_str() {
            "env" => {
                index += 1;
                let mut option_phase = true;
                while index < values.len() {
                    let token = values[index].as_str();
                    if option_phase && token == "--" {
                        option_phase = false;
                        index += 1;
                        continue;
                    }
                    if is_assignment(token) {
                        override_ |= sets_git_target(token);
                        index += 1;
                        continue;
                    }
                    if option_phase && matches!(token, "-i" | "--ignore-environment" | "-0" | "--null" | "--debug") {
                        index += 1;
                        continue;
                    }
                    if option_phase && matches!(token, "-u" | "--unset" | "-C" | "--chdir" | "-a" | "--argv0") {
                        if index + 1 >= values.len() {
                            return None;
                        }
                        // 자식 실행 폴더 바꿈은 지금 대상 저장소와 같다고 증명할 수 없다.
                        if matches!(token, "-C" | "--chdir") {
                            return uncertain_git(index + 2, override_);
                        }
                        index += 2;
                        continue;
                    }
                    if option_phase && (token.starts_with("--unset=") || token.starts_with("--chdir=") || token.starts_with("--argv0=")) {
                        if token.starts_with("--chdir=") {
                            return uncertain_git(index + 1, override_);
                        }
                        index += 1;
                        continue;
                    }
                    if option_phase && token.starts_with('-') {
                        return uncertain_git(index + 1, override_);
                    }
                    break;
                }
            }
            "command" => {
                index += 1;
                while index < values.len() {
                    let token = values[index].as_str();
                    if matches!(token, "--" | "-p") {
                        index += 1;
                        continue;
                    }
                    if matches!(token, "-v" | "-V") {
                        return None;
                    }
                    if token.starts_with('-') {
                        return uncertain_git(index + 1, override_);
                    }
                    break;
                }
            }
            "exec" => {
                index += 1;
                while index < values.len() {
                    let token = values[index].as_str();
                    if matches!(token, "--" | "-c" | "-l") {
                        index += 1;
                        continue;
                    }
                    if token == "-a" {
                        if index + 1 >= values.len() {
                            return None;
                        }
                        index += 2;
                        continue;
                    }
                    if token.starts_with('-') {
                        return uncertain_git(index + 1, override_);
                    }
                    break;
                }
            }
            "nohup" => {
                index += 1;
                match values.get(index).map(String::as_str) {
                    Some("--") => index += 1,
                    Some(token) if token.starts_with('-') => return uncertain_git(index + 1, override_),
                    _ => {}
                }
            }
            "nice" => {
                index += 1;
                while index < values.len() {
                    let token = values[index].as_str();
                    if token == "--" {
                        index += 1;
                        break;
                    }
                    if matches!(token, "-n" | "--adjustment") {
                        if index + 1 >= values.len() {
                            return None;
                        }
                        index += 2;
                        continue;
                    }
                    if token.starts_with("--adjustment=") || NICE_ADJUSTMENT.is_match(token) {
                        index += 1;
                        continue;
                    }
                    if token.starts_with('-') {
                        return uncertain_git(index + 1, override_);
                    }
                    break;
                }
            }
            "timeout" => {
                index += 1;
                while index < values.len() {
                    let token = values[index].as_str();
                    if token == "--" {
                        index += 1;
                        break;
                    }
                    if matches!(token, "-k" | "--kill-after" | "-s" | "--signal") {
                        if index + 1 >= values.len() {
                            return None;
                        }
                        index += 2;
                        continue;
                    }
                    if matches!(token, "--foreground" | "--preserve-status" | "--verbose") || token.starts_with("--kill-after=") || token.starts_with("--signal=") {
                        index += 1;
                        continue;
                    }
                    if token.starts_with('-') {
                        return uncertain_git(index + 1, override_);
                    }
                    break;
                }
                if index >= values.len() {
                    return None;
                }
                index += 1; // 기간
            }
            "sudo" => {
                index += 1;
                match values.get(index).map(String::as_str) {
                    Some("--") => index += 1,
                    // sudo 옵션 문법은 플랫폼마다 넓고 옵션 값이 명령처럼 보일 수 있다.
                    Some(token) if token.starts_with('-') => return uncertain_git(index + 1, override_),
                    _ => {}
                }
                while index < values.len() && is_assignment(&values[index]) {
                    override_ |= sets_git_target(&values[index]);
                    index += 1;
                }
            }
            name if runs_next_word(name) => {
                index += 1;
                let options = values[index..].iter().take_while(|word| word.starts_with('-')).count();
                index += options;
                let plain = |word: &String| is_git(word) || COMMAND_WRAPPERS.contains(&command_name(word, os).as_str()) || runs_next_word(&command_name(word, os));
                if options == 0 || values.get(index).is_none_or(plain) {
                    continue;
                }
                // 다음 낱말이 옵션의 값인지 모른다. 글만 다루는 명령의 인자는 자료다.
                let data = values[index..].iter().position(|word| DATA_COMMANDS.contains(&command_name(word, os).as_str()) && !is_git(word)).map_or(values.len(), |at| index + at);
                return uncertain_git(index, override_).filter(|found| found.index < data);
            }
            _ => {
                // 명령 낱말 자체가 변수·명령 치환이면 실행 시점에 감싸는 명령이 될 수 있다. 뒤 git 을 불확실로 올린다.
                if values[index].contains(['$', '`']) {
                    return uncertain_git(index + 1, override_);
                }
                return None;
            }
        }
    }
    None
}

/// 셸이 아직 펼치지 않은 변수 표기(처음 나온 차례, 겹침 없음).
pub fn unexpanded_parameters(value: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for matched in SHELL_PARAMETER.find_iter(value) {
        if !found.iter().any(|seen| seen == matched.as_str()) {
            found.push(matched.as_str().to_string());
        }
    }
    found
}

/// 엔진 호출 하나 — 표지 낱말, 그 뒤 낱말, 따옴표로 묶인 글 안에서 찾았는지.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineInvocation {
    pub program: String,
    pub args: Vec<String>,
    /// 따옴표로 묶인 글 안에서 찾은 호출. 그 글을 무엇이 실행하는지는 정적으로 모른다.
    pub quoted: bool,
}

/// argv 의 표지 낱말(이름이 `pm`)마다 호출 하나를 내고 그 뒤 낱말을 인자로 본다. 앞에 붙은 해석기·옵션·감싸는 명령은 보지
/// 않고 첫 표지에서 멈추지 않는다. 표지가 아닌 낱말이 간접 글 낱말로 둘 이상이면(따옴표로 묶인 명령 글) 안의 표지도 찾아
/// `quoted` 로 둔다.
pub fn engine_invocations(argv: &[String], os: Os) -> Vec<EngineInvocation> {
    let mut found = Vec::new();
    for (index, value) in argv.iter().enumerate() {
        if command_name(value, os) == ENGINE_COMMAND_NAME {
            found.push(EngineInvocation { program: value.clone(), args: argv[index + 1..].to_vec(), quoted: false });
            continue;
        }
        let words = indirect_words(value);
        if words.len() > 1 {
            found.extend(engine_invocations(&words, os).into_iter().map(|inner| EngineInvocation { quoted: true, ..inner }));
        }
    }
    found
}

/// 인자를 글로만 쓰고 다른 프로그램을 띄우지 않는 명령. 그 인자에 든 `pm` 은 자료다.
const DATA_COMMANDS: &[&str] = &[
    "echo", "printf", "grep", "egrep", "fgrep", "rg", "git", "gh", "cat", "ls", "less", "more", "head", "tail", "sed", "awk", "wc", "man", "which", "type",
    "test", "[", ":", "true", "false", "cd", "write-output", "write-host", "select-string", "get-content",
];

/// 보거나 찾기만 하는 명령인가. `git` 과 `gh` 는 아니다.
pub fn only_shows(word: &str, os: Os) -> bool {
    let name = command_name(word, os);
    DATA_COMMANDS.contains(&name.as_str()) && !matches!(name.as_str(), "git" | "gh")
}

/// 뒤의 낱말을 명령으로 돌리는 명령. 옵션의 값과 명령을 가리지 않고, 뒤의 낱말마다 도는 것으로 본다.
const PREFIX_COMMANDS: &[&str] = &["setsid", "stdbuf", "ionice", "time", "!", "coproc"];

/// 간단 명령이 실제로 돌리는 명령들. 실행 위치의 확실성은 보지 않는다. 명령 자신, 감싸는 명령(`env -u X`, `setsid`) 뒤의 것, 글을 다시 실행하는
/// 명령(`sh -c`, `eval`)의 글 안의 것이다. 글만 다루는 명령(`echo`, `grep`)의 인자와 메시지 속의 낱말은 자료라 내지 않는다. `pm` 은 모르는 명령
/// (`cargo run --bin`) 뒤에 있어도 도는 것으로 본다.
pub fn runs(command: &[String], os: Os) -> Vec<Vec<String>> {
    let start = command.iter().position(|word| !is_assignment(word)).unwrap_or(command.len());
    let Some(head) = command.get(start) else { return Vec::new() };
    let head = command_name(head, os);
    let whole = std::iter::once(run(&command[start..], os));
    if command.get(start + 1).is_some_and(|word| head == "command" && matches!(word.as_str(), "-v" | "-V")) {
        return Vec::new();
    }
    if head == ENGINE_COMMAND_NAME || DATA_COMMANDS.contains(&head.as_str()) {
        return whole.collect();
    }
    let wraps = COMMAND_WRAPPERS.contains(&head.as_str()) || PREFIX_COMMANDS.contains(&head.as_str());
    let again = (start..command.len()).find_map(|index| indirect_executor(command, index, os).map(|(name, texts)| (index, name, texts)));
    // 낱말 그대로인 명령은 `last` 앞에서만 찾는다.
    let bare = |last: usize| (start + 1..last).filter(|index| wraps || command_name(&command[*index], os) == ENGINE_COMMAND_NAME).map(|index| run(&command[index..], os));
    let found: Vec<Vec<String>> = match again {
        None => bare(command.len()).collect(),
        // 넘기는 명령을 낱말로 알 수 있다.
        Some((index, name, texts)) if name == "find" => bare(index).chain(find_commands(&texts).into_iter().flat_map(|words| runs(words, os))).collect(),
        Some((index, name, texts)) if name == "xargs" => bare(index).chain(runs(xargs_command(&texts), os)).collect(),
        // 인자들을 빈칸으로 이어 한 글로 돌린다.
        Some((_, name, texts)) if name == "eval" => bare(command.len()).chain(text_runs(&texts.join(" "), os)).collect(),
        Some((_, name, texts)) if TEXT_EXECUTORS.contains(&name.as_str()) => bare(command.len()).chain(texts.iter().flat_map(|text| text_runs(text, os))).collect(),
        Some((_, _, texts)) => bare(command.len()).chain(pm_runs(&texts, os)).collect(),
    };
    whole.chain(found).collect()
}

/// 낱말들 속에서 `pm` 으로 읽히는 모든 호출.
pub fn pm_runs(words: &[String], os: Os) -> Vec<Vec<String>> {
    engine_invocations(words, os).into_iter().map(|call| run(&[vec![call.program], call.args].concat(), os)).collect()
}

/// 도는 명령의 낱말. `cargo run --bin pm -- <인자>` 처럼 앞에 붙은 `--` 는 `pm` 이 받지 않는다.
fn run(words: &[String], os: Os) -> Vec<String> {
    let dashes = words[1..].iter().take_while(|word| *word == "--" && command_name(&words[0], os) == ENGINE_COMMAND_NAME).count();
    std::iter::once(&words[0]).chain(&words[1 + dashes..]).cloned().collect()
}

/// `find` 가 돌리는 명령들.
fn find_commands(words: &[String]) -> Vec<&[String]> {
    let starts = words.iter().enumerate().filter(|(_, word)| FIND_ACTIONS.contains(&word.as_str())).map(|(index, _)| index + 1);
    starts.map(|start| &words[start..start + words[start..].iter().position(|word| word == ";").unwrap_or(words.len() - start)]).collect()
}

/// `xargs` 가 돌리는 명령. 모르는 옵션의 값은 명령으로 보인다.
fn xargs_command(words: &[String]) -> &[String] {
    let mut start = 0;
    while let Some(word) = words.get(start).filter(|word| word.starts_with('-')) {
        start += if XARGS_VALUE_OPTIONS.contains(&word.as_str()) { 2 } else { 1 };
    }
    words.get(start..).unwrap_or_default()
}

/// 셸이 돌릴 글 하나의 명령들. 변수, 치환, 다른 명령에 넘기는 글이 있어 나누어서는 알 수 없으면 글 안의 모든 `pm` 도 돈다고 본다.
fn text_runs(text: &str, os: Os) -> Vec<Vec<String>> {
    let words = indirect_words(text);
    // 낱말 하나는 부르는 쪽이 이미 봤다.
    if words.len() < 2 {
        return Vec::new();
    }
    let parsed = shell_segments(text, Syntax::Bash);
    let several = |segments: &[Vec<String>]| segments.len() > 1 && segments.iter().any(|segment| runs_text(segment, os));
    let hidden = ["$", "`", "<(", "<<"].iter().any(|sign| text.contains(sign)) || parsed.as_ref().is_none_or(|parsed| several(&parsed.segments));
    let segments = parsed.map(|parsed| parsed.segments).unwrap_or_default();
    segments.iter().flat_map(|segment| runs(segment, os)).chain(hidden.then(|| pm_runs(&words, os)).into_iter().flatten()).collect()
}

/// 이 명령이 인자나 표준 입력의 글을 다시 실행하는가(`sh`, `eval`, `xargs`). `find` 와 `xargs` 는 넘기는 명령을 보고 정한다.
pub fn runs_text(command: &[String], os: Os) -> bool {
    let is_data = |words: &[String]| words.first().is_none_or(|word| DATA_COMMANDS.contains(&command_name(word, os).as_str()));
    (0..command.len()).filter_map(|index| indirect_executor(command, index, os)).any(|(name, texts)| match name.as_str() {
        "find" => find_commands(&texts).into_iter().any(|words| runs_text(words, os)),
        "xargs" => !is_data(xargs_command(&texts)),
        _ => true,
    })
}

/// 이 명령이 표준 입력의 글을 셸로 돌리는가. 스크립트 파일이나 `-c` 의 글을 받은 셸에게 입력은 자료다.
pub fn runs_input(command: &[String], os: Os) -> bool {
    let Some((name, arguments)) = indirect_executor(command, command_word_index(command, os), os) else { return false };
    let shell = matches!(name.as_str(), "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "cmd" | "powershell" | "pwsh" | "invoke-expression" | "iex");
    let reads_all = |word: &String| matches!(word.as_str(), "-" | "-s" | "/dev/stdin");
    let given_text = |word: &String| word.starts_with('-') && !word.starts_with("--") && word.to_lowercase().ends_with('c');
    shell && (arguments.iter().any(reads_all) || arguments.iter().all(|word| word.starts_with(['-', '+', '/']) && !given_text(word)))
}

/// 하네스 세션을 task 의 이름 하나로 등록하는 `pm` 호출의 값(글 그대로. 미확장 여부는 부르는 쪽이 `unexpanded_parameters` 로
/// 본다). `pm bootstrap --task <task>` 의 이름은 `pm`, `pm session join <이름> --task <task>` 는 그 이름이다. 프로젝트의 세션이면
/// `--task` 를 적었든 아니든 `task` 가 빈 글이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCall {
    pub home: Option<String>,
    pub task: String,
    pub name: String,
}

/// 긴 옵션 `given` 이 `name` 의 줄임(최소 `min_len` 글자)이거나 그 자체인가. 값이 `=` 로 붙었으면 그 값도 낸다.
fn long_option<'a>(given: &'a str, name: &str, min_len: usize) -> Option<Option<&'a str>> {
    let (head, value) = match given.split_once('=') {
        Some((head, value)) => (head, Some(value)),
        None => (given, None),
    };
    (head.len() >= min_len && name.starts_with(head) && head.starts_with("--")).then_some(value)
}

/// 옵션 값 자리의 낱말(`-` 로 시작하는 두 글자 이상은 값이 아니다).
fn option_value(args: &[String], index: usize) -> Option<&String> {
    args.get(index).filter(|value| !(value.starts_with('-') && value.len() > 1))
}

/// `pm` 뒤 낱말(`args`)에서 뿌리 옵션(`--home`, 줄임 `--ho` 부터. `--h` 는 `--help` 와 모호하다)을 떼고 그 값과 나머지를 준다.
/// 도움말, 판 번호, 모르는 옵션, 값 없는 `--home` 이면 None(clap 이 명령을 실행하지 않는다).
pub fn skip_root_options(args: &[String]) -> Option<(Option<String>, &[String])> {
    let mut home: Option<String> = None;
    let mut index = 0;
    while let Some(token) = args.get(index).filter(|token| token.starts_with('-')) {
        match long_option(token, "--home", 4)? {
            Some(value) => {
                home = Some(value.to_string());
                index += 1;
            }
            None => {
                home = Some(option_value(args, index + 1)?.clone());
                index += 2;
            }
        }
    }
    Some((home, &args[index..]))
}

/// `pm` 뒤 낱말(`args`)이 세션을 등록하는 호출이면 그 값(clap `infer_long_args`·`args_override_self` 와 같게 줄임 인자를 받고
/// 마지막 값을 쓴다). 등록 명령이 아니거나, 이름이나 있어야 할 `--task` 값이 없거나, 도움말이면 None(clap 이 실행하지 않는다). `--` 뒤는
/// 보지 않는다.
pub fn session_call(args: &[String]) -> Option<SessionCall> {
    let (home, rest) = skip_root_options(args)?;
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    let (mut names, options) = match words.as_slice() {
        ["bootstrap", ..] => (vec![PM_NAME.to_string()], &rest[1..]),
        ["session", "join", ..] => (Vec::new(), &rest[2..]),
        _ => return None,
    };
    let mut task: Option<String> = None;
    let mut position = 0;
    while let Some(token) = options.get(position).filter(|token| *token != "--") {
        if token == "-h" || long_option(token, "--help", 3).is_some() {
            return None;
        }
        match long_option(token, "--task", 3) {
            Some(Some(value)) => task = Some(value.to_string()),
            Some(None) => {
                task = Some(option_value(options, position + 1)?.clone());
                position += 1;
            }
            None if token.starts_with('-') => {}
            None => names.push(token.clone()),
        }
        position += 1;
    }
    let [name]: [String; 1] = names.try_into().ok()?;
    let task = if project_wide_name(&name) { String::new() } else { task? };
    Some(SessionCall { home, task, name })
}

/// 글에 이름이 `pm` 인 낱말이 있는지. 역사선도 경로 구분자로 본다(PowerShell·cmd 표기).
pub fn pm_word_present(text: &str, os: Os) -> bool {
    indirect_words(text).iter().any(|word| command_name(&word.replace('\\', "/"), os) == ENGINE_COMMAND_NAME)
}

/// 실행 폴더를 바꾸는 명령의 갈래(PM 확인 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CwdChange {
    /// `cd`·`chdir`·`set-location`·`sl`.
    Change,
    /// `pushd`·`push-location`.
    Push,
    /// `popd`·`pop-location`.
    Pop,
}

/// 명령 이름(대소문자 무관)이 실행 폴더를 바꾸는 명령이면 그 갈래.
pub fn cwd_change_kind(name: &str) -> Option<CwdChange> {
    match name.to_lowercase().as_str() {
        "cd" | "chdir" | "set-location" | "sl" => Some(CwdChange::Change),
        "pushd" | "push-location" => Some(CwdChange::Push),
        "popd" | "pop-location" => Some(CwdChange::Pop),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_string).collect()
    }

    fn git_at(text: &str) -> Option<(usize, bool, bool)> {
        shell_git_command(&words(text), Os::Other).map(|found| (found.index, found.certain, found.target_repo_env_override))
    }

    fn engine(argv: &[&str]) -> Vec<(String, Vec<String>, bool)> {
        let argv: Vec<String> = argv.iter().map(|value| value.to_string()).collect();
        engine_invocations(&argv, Os::Other).into_iter().map(|call| (call.program, call.args, call.quoted)).collect()
    }

    fn bootstrap(text: &str) -> Option<(Option<String>, String)> {
        session_call(&words(text)).map(|call| {
            assert_eq!(call.name, "pm", "{text}");
            (call.home, call.task)
        })
    }

    fn join(text: &str) -> Option<(String, String)> {
        session_call(&words(text)).map(|call| (call.name, call.task))
    }

    /// 기대값은 Python 판 실측(감싸는 명령 X36~X43 포함)이고, 다른 곳은 D 번호·PM 확인 번호를 적었다.
    #[test]
    fn command_words_wrappers_and_engine_calls() {
        // 감싸는 명령과 확실성.
        assert_eq!(git_at("env -i git reset --hard"), Some((2, true, false)));
        assert_eq!(git_at("env --chdir=/x git reset --hard"), Some((2, false, false)));
        assert_eq!(git_at("nice -10 git reset --hard"), Some((2, true, false)));
        assert_eq!(git_at("timeout -s KILL 5 git reset --hard"), Some((4, true, false)));
        assert_eq!(git_at("timeout --signal=KILL 5 git a"), Some((3, true, false)));
        assert_eq!(git_at("sudo -u root git reset --hard"), Some((3, false, false)));
        assert_eq!(git_at("command -v git"), None);
        assert_eq!(git_at("exec -a name git reset --hard"), Some((3, true, false)));
        assert_eq!(git_at("nohup -- git reset --hard"), Some((2, true, false)));
        assert_eq!(git_at("nohup -x git a"), Some((2, false, false)));
        assert_eq!(git_at("FOO=1 GIT_DIR=/x git status"), Some((2, true, true)));
        assert_eq!(git_at("env GIT_WORK_TREE=/x git st"), Some((2, true, true)));
        assert_eq!(git_at("sudo GIT_DIR=/x git st"), Some((2, true, true)));
        assert_eq!(git_at("exec env -i command git log"), Some((4, true, false)));
        assert_eq!(git_at("echo git reset"), None);
        assert_eq!(git_at("$X git reset"), Some((1, false, false)));
        assert_eq!(git_at("timeout 5"), None);
        assert_eq!(git_at("env -u"), None);
        assert_eq!(git_at("/usr/bin/git x"), Some((0, true, false)));
        // D7: 이름을 접는다(Python 은 셋 모두 None).
        assert_eq!(git_at("GIT.EXE reset --hard"), Some((0, true, false)));
        assert_eq!(git_at("git.exe reset --hard"), Some((0, true, false)));
        assert_eq!(git_at("ENV -i Git reset"), Some((2, true, false)));
        assert_eq!(shell_git_command(&words("C:/Git/bin/git.exe -C C:/w reset --hard"), Os::Windows).map(|found| found.index), Some(0));

        assert_eq!(command_word_index(&words("2 FOO=1 env -x bash"), Os::Other), 4);
        assert_eq!(command_word_index(&words("nohup"), Os::Other), 1);
        assert_eq!(command_word_index(&words("-x -y"), Os::Other), 2);
        // D2: ASCII 숫자만 fd 번호로 건너뛴다.
        assert_eq!(command_word_index(&words("² bash"), Os::Other), 0);
        let executor = |text: &str| indirect_executor(&words(text), 0, Os::Other).map(|(name, args)| (name, args.join(" ")));
        assert_eq!(executor("python3 -c x"), Some(("python3".into(), "-c x".into())));
        assert_eq!(executor("python3.12 -Xc x"), Some(("python3.12".into(), "-Xc x".into())));
        assert_eq!(executor("py x.py"), None);
        assert_eq!(executor("perl -n x"), None);
        assert_eq!(executor("Python3.exe -c x"), Some(("python3".into(), "-c x".into())), "D7");
        // PM 확인 2: PowerShell·cmd 실행 파일.
        assert_eq!(executor("cmd /c git reset --hard"), Some(("cmd".into(), "/c git reset --hard".into())));
        assert_eq!(executor("PowerShell.exe -Command x"), Some(("powershell".into(), "-Command x".into())));
        assert_eq!(executor("pwsh -c x"), Some(("pwsh".into(), "-c x".into())));
        assert_eq!(indirect_executor(&words("a"), 3, Os::Other), None, "자리 밖은 None");

        assert_eq!(unexpanded_parameters("a$HOME${X}$1$@$$${}$x"), ["$HOME", "${X}", "$1", "$@", "$$", "$x"]);
        assert_eq!(unexpanded_parameters("$HOME/$HOME"), ["$HOME"]);
        assert!(unexpanded_parameters("${a\n}").is_empty());

        // 이름(Windows 는 ntpath, D7 접기).
        for (word, os, name) in [
            ("C:\\Git\\bin\\git.exe", Os::Windows, "git"),
            ("C:\\Git\\bin\\git.exe", Os::Other, "c:\\git\\bin\\git"),
            ("\\\\srv\\share", Os::Windows, ""),
            ("\\\\?\\UNC\\a\\b\\c", Os::Windows, "c"),
            ("a:b:c", Os::Windows, "b:c"),
            ("C:", Os::Windows, ""),
            ("C:x", Os::Windows, "x"),
            ("git.exe/.", Os::Other, "git"),
            ("..", Os::Other, ".."),
            ("/", Os::Other, ""),
            ("x.EXE.exe", Os::Other, "x.exe"),
        ] {
            assert_eq!(command_name(word, os), name, "{word:?} {os:?}");
        }

        // 엔진 호출(Python 시험 `test_engine_invocation_details_reads_the_word_after_the_first_marker` 를 `pm` 표지로).
        let owned = |values: &[&str]| values.iter().map(|value| value.to_string()).collect::<Vec<_>>();
        assert_eq!(engine(&["py", "-3", "pm", "board", "claim", "T-1"]), [("pm".into(), owned(&["board", "claim", "T-1"]), false)]);
        assert_eq!(engine(&["nohup", "./.project_manager/bin/pm", "board", "list"]), [("./.project_manager/bin/pm".into(), owned(&["board", "list"]), false)]);
        assert_eq!(engine(&["cat", "pm"]), [("pm".into(), owned(&[]), false)]);
        assert!(engine(&["uv", "run", "pytest", "-q"]).is_empty());
        assert_eq!(engine(&["bash", "-c", "pm board claim T-1"]), [("pm".into(), owned(&["board", "claim", "T-1"]), true)]);
        assert!(engine(&["bash", "-c", "echo a\necho b"]).is_empty());
        assert!(engine(&["$PM", "board"]).is_empty(), "펼침이 든 낱말은 표지가 아니다");
        assert_eq!(engine(&["C:/x/bin/PM.EXE", "bootstrap"]).len(), 1, "D7");
        assert_eq!(engine(&["pm", "x", "pm", "y"]).len(), 2, "첫 표지에서 멈추지 않는다");

        // 부트스트랩: clap 처럼 줄임 인자와 마지막 값(D3), 뿌리 `--home`.
        assert_eq!(bootstrap("bootstrap --task t1"), Some((None, "t1".into())));
        assert_eq!(bootstrap("bootstrap --ta t1 --task t2"), Some((None, "t2".into())));
        assert_eq!(bootstrap("bootstrap --t=t1 --json"), Some((None, "t1".into())));
        assert_eq!(bootstrap("--home /h bootstrap --task t1"), Some((Some("/h".into()), "t1".into())));
        assert_eq!(bootstrap("--hom=$H bootstrap --task=t1"), Some((Some("$H".into()), "t1".into())));
        assert_eq!(bootstrap("board list --task x"), None);
        assert_eq!(bootstrap("bootstrap --json"), None);
        assert_eq!(bootstrap("bootstrap --task"), None);
        assert_eq!(bootstrap("bootstrap --task --json"), None);
        assert_eq!(bootstrap("bootstrap --help --task t"), None);
        assert_eq!(bootstrap("bootstrap --task t -h"), None);
        assert_eq!(bootstrap("--h /h bootstrap --task t"), None, "--h 는 --home 과 --help 사이 모호");
        assert_eq!(bootstrap("--x bootstrap --task t"), None);
        assert_eq!(bootstrap("--home"), None);
        assert_eq!(bootstrap("bootstrap -- --task t"), None);
        assert_eq!(bootstrap(""), None);
        // 역할 등록: 이름과 옵션의 차례는 관계없고, 이름이 하나가 아니면 clap 이 실행하지 않는다.
        let developer = Some(("developer".to_string(), "t1".to_string()));
        assert_eq!(join("session join developer --task t1"), developer);
        assert_eq!(join("--home=/h session join --ta=t1 developer"), developer);
        for refused in ["session join --task t1", "session join developer", "session join a b --task t1", "session join developer --task t1 --help", "session inbox --task t1"] {
            assert_eq!(join(refused), None, "{refused}");
        }
        // 프로젝트의 세션은 `--task` 를 적었든 아니든 같은 등록이다.
        for text in ["session join code-reviewer", "session join code-reviewer --task main", "session join --task=billing code-reviewer"] {
            assert_eq!(join(text), Some(("code-reviewer".to_string(), String::new())), "{text}");
        }
        assert_eq!(join("session join code-reviewer#2"), Some(("code-reviewer#2".to_string(), String::new())));
        for refused in ["session join code-reviewer --task", "session join code-reviewer --help", "session join code-reviewer x", "session join qa", "session join"] {
            assert_eq!(join(refused), None, "{refused}");
        }

        // 실제로 도는 `pm`. 다른 명령 뒤와 다시 실행하는 글 안의 것까지다.
        let every = |argv: &[&str]| super::runs(&owned(argv), Os::Other).into_iter().map(|words| words.join(" ")).collect::<Vec<_>>();
        let runs = |argv: &[&str]| super::runs(&owned(argv), Os::Other).into_iter().filter(|words| command_name(&words[0], Os::Other) == "pm").map(|words| words[1..].join(" ")).collect::<Vec<_>>();
        for argv in [
            &["gh", "release", "delete", "v1"][..],
            &["A=1", "gh", "release", "delete", "v1"],
            &["env", "-u", "X", "gh", "release", "delete", "v1"],
            &["setsid", "-f", "gh", "release", "delete", "v1"],
            &["sh", "-c", "cd a && gh release delete v1"],
            &["bash", "-c", "gh release delete v1 --repo $R"],
            &["xargs", "-n", "1", "gh", "release", "delete", "v1"],
        ] {
            assert!(every(argv).iter().any(|text| text.starts_with("gh release delete v1")), "{argv:?}: {:?}", every(argv));
        }
        for argv in [&["echo", "gh", "release", "delete"][..], &["git", "commit", "-m", "gh release delete v1"], &["make", "gh", "release"], &["bash", "-c", "echo gh release delete v1"]] {
            assert!(!every(argv).iter().any(|text| text.starts_with("gh")), "{argv:?}: {:?}", every(argv));
        }
        for argv in [
            &["pm", "hook", "x"][..],
            &["A=1", "./bin/pm", "hook", "x"],
            &["env", "-u", "CLAUDE_CODE_SESSION_ID", "pm", "hook", "x"],
            &["sudo", "-u", "me", "pm", "hook", "x"],
            &["setsid", "-f", "pm", "hook", "x"],
            &["nohup", "pm", "hook", "x"],
            &["cargo", "run", "--bin", "pm", "--", "hook", "x"],
            &["sh", "-c", "pm hook x"],
            &["setsid", "env", "-u", "X", "bash", "-c", "cd a; pm hook x"],
            &["eval", "pm", "hook", "x"],
            &["bash", "-c", "grep -q a b && pm hook x"],
            &["bash", "-c", "echo pm hook x | sh"],
            &["bash", "-c", "C='pm hook x'; $C"],
            &["bash", "-c", "grep $(pm hook x) a"],
            &["bash", "-c", "bash -c 'pm hook x'"],
            &["script", "-qc", "env -u X pm hook x", "/dev/null"],
            &["flock", "f", "pm", "hook", "x"],
            &["find", ".", "-exec", "grep", "a", "{}", ";", "-exec", "pm", "hook", "x", ";"],
            &["find", ".", "-exec", "sh", "-c", "pm hook x", ";"],
            &["xargs", "-I", "{}", "env", "pm", "hook", "x"],
            &["xargs", "sh", "-c", "pm hook x"],
            &["python3", "-c", "run('pm hook x')"],
        ] {
            let found = runs(argv);
            assert!(found.iter().any(|args| args.starts_with("hook x")), "{argv:?}: {found:?}");
        }
        for argv in [&["echo", "pm", "hook", "x"][..], &["grep", "pm hook", "README.md"], &["git", "commit", "-m", "pm hook x"], &["python3", "a.py", "pm hook x"], &["A=1"], &[],
            &["find", ".", "-exec", "grep", "-l", "pm hook", "{}", ";"], &["find", ".", "-name", "pm hook*"], &["bash", "-c", "grep -rn 'pm hook' crates"], &["bash", "-c", "cd a; grep -rn 'pm hook' b && echo pm hook"],
            &["xargs", "grep", "pm hook"], &["xargs", "-n", "1", "grep", "-l", "pm hook"], &["command", "-v", "pm", "hook"], &["flock", "f", "cargo", "test"], &["tmux", "ls"]] {
            assert!(runs(argv).is_empty(), "{argv:?}");
        }
        assert_eq!(runs(&["pm", "session", "send", "developer", "pm hook x"]), ["session send developer pm hook x"], "메시지 속의 `pm` 은 따로 나오지 않는다");
        for (argv, runs) in [(&["xargs", "sh"][..], true), (&["xargs", "env"], true), (&["xargs", "-n", "1", "grep", "a"], false), (&["find", ".", "-exec", "sh", "{}", ";"], true), (&["find", ".", "-type", "f"], false)] {
            assert_eq!(runs_text(&owned(argv), Os::Other), runs, "{argv:?}");
        }
        assert!(runs_text(&owned(&["nohup", "bash"]), Os::Other) && !runs_text(&owned(&["cat", "a"]), Os::Other));

        // 이름이 `pm` 인 낱말(역사선 경로 포함).
        assert!(pm_word_present("cd x && .\\.project_manager\\bin\\pm.exe bootstrap --task t", Os::Other));
        assert!(pm_word_present("bash -c 'pm board list'", Os::Other));
        assert!(!pm_word_present("npm install && pmx", Os::Other));

        assert_eq!(cwd_change_kind("Set-Location"), Some(CwdChange::Change));
        assert_eq!(cwd_change_kind("chdir"), Some(CwdChange::Change));
        assert_eq!(cwd_change_kind("Push-Location"), Some(CwdChange::Push));
        assert_eq!(cwd_change_kind("popd"), Some(CwdChange::Pop));
        assert_eq!(cwd_change_kind("cdx"), None);
    }
}
