//! git 이 아닌 파일 명령의 슬롯·공용 저장소 삭제·이동 형태 (Python `domain/shell_policy` 의 rm·mv·find·rsync·삭제 API·보호
//! 대상).
//!
//! 손 git 거부를 파일 명령이나 해석기 코드의 삭제 API 로 돌아가지 못하게 같은 판정 자리에서 본다. 보호 대상은 PM 홈의 슬롯
//! 폴더·그 git 연결(`<slot>/.git`)·공용 저장소(`.repos/`)다. 대상 경로 풀기와 판정은 부르는 쪽(가드)이 한다.

use crate::git_policy::GuardCase;
use crate::platform::Os;
use crate::shell_command::{command_name, command_word_index, indirect_executor, is_assignment, COMMAND_WRAPPERS};
use crate::shell_read::{
    heredoc_declarations, nested_commands, normalize_line_continuations, normalize_path_notation, shell_segments, strip_comments, without_redirections,
    ShellGitInvocation, ShellName, Syntax, PY_SPACE_CLASS, RESERVED_WORDS,
};
use pm_pycompat::pyfnmatch::fnmatchcase;
use regex::Regex;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

/// 경로 자체를 지우는 명령. 대상 경로를 정적으로 못 풀면 파괴 형태로 본다. PowerShell·cmd 이름 다섯은 Rust 판에서 더했다
/// (PM 확인 2).
const PATH_REMOVAL_COMMANDS: &[&str] = &["rm", "rmdir", "unlink", "shred", "remove-item", "ri", "rd", "del", "erase"];

/// 파일 삭제·이동 명령 전체.
pub const FILE_REMOVAL_COMMANDS: &[&str] =
    &["rm", "rmdir", "unlink", "shred", "remove-item", "ri", "rd", "del", "erase", "mv", "find", "rsync"];

/// 삭제 API 가운데 옮기기.
const FILE_MOVE_API_NAMES: &[&str] = &["rename", "replace", "move", "renameSync"];

/// 간접 글 낱말의 명령 경계.
const INDIRECT_BOUNDARY: &[&str] = &[";", "&", "|", ")", "]", "}", "\n"];

/// xargs 가 입력으로 붙이는 대상 자리표시(`$` 가 있어 정적으로 풀 수 없는 경로가 된다).
const XARGS_OPERAND_PLACEHOLDER: &str = "$XARGS";

const MV_VALUE_OPTIONS: &[&str] = &["-t", "--target-directory", "-S", "--suffix"];
const FIND_EXEC_ACTIONS: &[&str] = &["-exec", "-execdir", "-ok", "-okdir"];
const FIND_VALUE_OPTIONS: &[&str] = &["-maxdepth", "-mindepth", "-newer", "-type", "-mtime", "-mmin", "-size", "-user", "-group", "-perm"];
/// 이름·경로로 대상을 좁히는 find 식.
const FIND_NAME_PREDICATES: &[&str] = &["-name", "-iname", "-path", "-ipath", "-wholename", "-iwholename", "-regex", "-iregex"];
/// 대소문자를 가리지 않는 find 식(D6: 패턴과 보호 이름을 소문자로 접어 대조한다).
const FIND_CASELESS_PREDICATES: &[&str] = &["-iname", "-ipath", "-iwholename", "-iregex"];
const RSYNC_VALUE_OPTIONS: &[&str] = &[
    "-e", "--rsh", "--exclude", "--include", "--filter", "-f", "--exclude-from", "--include-from", "--files-from", "--backup-dir",
    "--suffix", "--chmod", "--rsync-path", "--log-file", "--partial-dir", "--temp-dir", "-T", "--compare-dest", "--copy-dest",
    "--link-dest", "--password-file", "--port", "--timeout", "--bwlimit", "--max-size", "--min-size", "--out-format", "--info",
    "--debug", "-M", "--remote-option",
];
/// find 패턴이 고를 수 있으면 보호 대상을 건드리는 이름.
const PROTECTED_NAMES: &[&str] = &[".git", ".repos"];

static INDIRECT_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r#"[;&|)\]}}\n]|[^{PY_SPACE_CLASS};&|()\[\]{{}},'"`]+"#)).expect("상수 정규식")
});
static FILE_REMOVAL_API: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\.)(rmtree|remove|removedirs|unlink|rmdir|rmSync|rmdirSync|unlinkSync|rm_rf|rm_r|rename|replace|move|renameSync)$")
        .expect("상수 정규식")
});
static RSYNC_REMOTE_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:rsync://|[^/]+:)").expect("상수 정규식"));
/// 실행 폴더를 바꾸는 낱말(앞뒤 글자가 ASCII 낱말 글자가 아님).
const INDIRECT_CWD_CHANGERS: &[&str] = &["cd", "pushd", "popd", "chdir"];

/// 삭제·이동 대상의 범위.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemovalScope {
    /// 경로 자체를 지우거나 옮김.
    SelfPath,
    /// 그 아래 항목을 지움.
    Contents,
    /// 그 안에 써 넣음(mv 목적지).
    Into,
}

impl RemovalScope {
    pub fn as_str(self) -> &'static str {
        match self {
            RemovalScope::SelfPath => "self",
            RemovalScope::Contents => "contents",
            RemovalScope::Into => "into",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovalTarget {
    pub token: String,
    pub scope: RemovalScope,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovalShape {
    pub verb: &'static str,
    pub targets: Vec<RemovalTarget>,
    /// 대상 경로를 정적으로 못 풀 때 파괴 형태로 거부할지(삭제) · 판정하지 않을지(mv).
    pub unresolved_is_destructive: bool,
}

/// 보호 대상 종류.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProtectedKind {
    Slot,
    SlotGit,
    Shared,
}

impl ProtectedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProtectedKind::Slot => "slot",
            ProtectedKind::SlotGit => "slot-git",
            ProtectedKind::Shared => "shared",
        }
    }

    /// 거부 문구의 대상 이름과 거부 경우.
    pub fn form(self) -> (&'static str, GuardCase) {
        match self {
            ProtectedKind::Slot => ("슬롯 폴더", GuardCase::SlotRemove),
            ProtectedKind::SlotGit => ("슬롯의 git 연결(.git)", GuardCase::AskUser),
            ProtectedKind::Shared => ("공용 저장소(.repos)", GuardCase::AskUser),
        }
    }

    /// 그 안의 항목을 건드려도 보호 대상이 망가지는 종류(슬롯 폴더 안 일반 파일은 정상 작업이다).
    fn is_internal(self) -> bool {
        matches!(self, ProtectedKind::SlotGit | ProtectedKind::Shared)
    }
}

/// 간접 실행 글의 낱말 — 따옴표·여는 괄호·쉼표는 구분자이고 명령 경계 글자는 따로 낸다(공백은 Python str 의 공백 집합).
pub fn indirect_words(text: &str) -> Vec<String> {
    INDIRECT_WORD.find_iter(text).map(|matched| matched.as_str().to_string()).collect()
}

/// 이름이 파일 삭제·이동 명령이거나 낱말이 삭제 API 인가(앞 거르기).
pub fn is_file_removal_word(word: &str, os: Os) -> bool {
    FILE_REMOVAL_COMMANDS.contains(&command_name(word, os).as_str()) || FILE_REMOVAL_API.is_match(word)
}

/// (operand, (옵션 이름, 값)) — `--` 뒤는 모두 operand.
fn removal_arguments(args: &[String], value_options: &[&str]) -> (Vec<String>, Vec<(String, Option<String>)>) {
    let mut operands = Vec::new();
    let mut options: Vec<(String, Option<String>)> = Vec::new();
    let mut options_open = true;
    let mut index = 0;
    while index < args.len() {
        let token = &args[index];
        if options_open && token == "--" {
            options_open = false;
        } else if options_open && token.starts_with('-') && token != "-" {
            let (name, value) = match token.split_once('=') {
                Some((name, value)) => (name.to_string(), Some(value.to_string())),
                None => (token.clone(), None),
            };
            let value = if value.is_none() && value_options.contains(&name.as_str()) && index + 1 < args.len() {
                index += 1;
                Some(args[index].clone())
            } else {
                value
            };
            set_option(&mut options, name, value);
        } else {
            operands.push(token.clone());
        }
        index += 1;
    }
    (operands, options)
}

/// Python dict 대입 — 같은 이름은 처음 자리에서 값만 바뀐다.
fn set_option(options: &mut Vec<(String, Option<String>)>, name: String, value: Option<String>) {
    match options.iter_mut().find(|(existing, _)| *existing == name) {
        Some((_, slot)) => *slot = value,
        None => options.push((name, value)),
    }
}

fn option_value<'a>(options: &'a [(String, Option<String>)], name: &str) -> Option<&'a Option<String>> {
    options.iter().find(|(existing, _)| existing == name).map(|(_, value)| value)
}

fn pattern_selects_protected(pattern: &str) -> bool {
    PROTECTED_NAMES.iter().any(|name| pattern.contains(name) || fnmatchcase(name, pattern) || fnmatchcase(&format!("x/{name}"), pattern))
}

/// 패턴이 `.git`·`.repos` 를 고를 수 있는가. 대소문자를 가리지 않는 식은 소문자로 접은 패턴으로도 본다(D6, 접기 전 판정도 그대로
/// 둔다).
fn find_pattern_may_select_protected(pattern: &str, caseless: bool) -> bool {
    pattern_selects_protected(pattern) || (caseless && pattern_selects_protected(&pattern.to_lowercase()))
}

fn find_removal_shape(args: &[String], os: Os) -> Option<RemovalShape> {
    let mut index = 0;
    while index < args.len() && (matches!(args[index].as_str(), "-H" | "-L" | "-P") || args[index].starts_with("-O")) {
        index += 1;
    }
    if args.get(index).is_some_and(|token| token == "-D") {
        index += 2;
    }
    let mut starts: Vec<String> = Vec::new();
    while index < args.len() && !args[index].starts_with('-') && !matches!(args[index].as_str(), "(" | "!" | ")" | ",") {
        starts.push(args[index].clone());
        index += 1;
    }
    let expression = args.get(index..).unwrap_or(&[]);
    let mut destructive = false;
    let mut patterns: Vec<(String, bool)> = Vec::new();
    let mut position = 0;
    while position < expression.len() {
        let token = expression[position].as_str();
        if FIND_EXEC_ACTIONS.contains(&token) {
            let command = expression.get(position + 1).map(String::as_str).unwrap_or("");
            let name = command_name(command, os);
            destructive = destructive || PATH_REMOVAL_COMMANDS.contains(&name.as_str()) || name == "mv";
            while position < expression.len() && !matches!(expression[position].as_str(), ";" | "+") {
                position += 1;
            }
        } else if token == "-delete" {
            destructive = true;
        } else if FIND_NAME_PREDICATES.contains(&token) && position + 1 < expression.len() {
            position += 1;
            // find 는 식을 왼쪽부터 평가한다: 삭제 동작 뒤의 이름 식은 이미 돈 삭제의 대상을 좁히지 않는다.
            if !destructive {
                patterns.push((expression[position].clone(), FIND_CASELESS_PREDICATES.contains(&token)));
            }
        } else if FIND_VALUE_OPTIONS.contains(&token) {
            position += 1;
        }
        position += 1;
    }
    if !destructive {
        return None;
    }
    // 이름·경로로 좁힌 삭제는 그 패턴이 .git·.repos 를 고를 수 있을 때만 보호 대상을 건드린다.
    if !patterns.is_empty() && !patterns.iter().any(|(pattern, caseless)| find_pattern_may_select_protected(pattern, *caseless)) {
        return None;
    }
    let starts = if starts.is_empty() { vec![".".to_string()] } else { starts };
    Some(RemovalShape {
        verb: "일괄 삭제",
        targets: starts.into_iter().map(|token| RemovalTarget { token, scope: RemovalScope::Contents }).collect(),
        unresolved_is_destructive: true,
    })
}

fn rsync_removal_shape(args: &[String]) -> Option<RemovalShape> {
    let (operands, options) = removal_arguments(args, RSYNC_VALUE_OPTIONS);
    let delete = options.iter().any(|(name, _)| name.starts_with("--delete") || name == "--del");
    let remove_sources = option_value(&options, "--remove-source-files").is_some();
    if operands.len() < 2 || !(delete || remove_sources) {
        return None;
    }
    let local: Vec<bool> = operands.iter().map(|token| !RSYNC_REMOTE_PATH.is_match(token)).collect();
    let mut targets = Vec::new();
    if delete && local.last() == Some(&true) {
        targets.push(RemovalTarget { token: operands[operands.len() - 1].clone(), scope: RemovalScope::Contents });
    }
    if remove_sources {
        for (token, is_local) in operands.iter().zip(&local).take(operands.len() - 1) {
            if *is_local {
                targets.push(RemovalTarget { token: token.clone(), scope: RemovalScope::Contents });
            }
        }
    }
    (!targets.is_empty()).then_some(RemovalShape { verb: "동기화 삭제", targets, unresolved_is_destructive: true })
}

/// 파일 명령 argv 가 경로를 지우거나 옮기는 형태면 그 대상.
pub fn file_removal_shape(argv: &[String], os: Os) -> Option<RemovalShape> {
    let name = command_name(argv.first()?, os);
    let args = &argv[1..];
    if PATH_REMOVAL_COMMANDS.contains(&name.as_str()) {
        let (operands, _) = removal_arguments(args, &[]);
        if operands.is_empty() {
            return None;
        }
        return Some(RemovalShape {
            verb: "지우기",
            targets: operands.into_iter().map(|token| RemovalTarget { token, scope: RemovalScope::SelfPath }).collect(),
            unresolved_is_destructive: true,
        });
    }
    match name.as_str() {
        "mv" => {
            let (mut operands, options) = removal_arguments(args, MV_VALUE_OPTIONS);
            // Python `options.get("-t") or options.get("--target-directory")`: 빈 값은 거짓이라 다음 값으로 간다.
            let given = |name: &str| option_value(&options, name).cloned().flatten();
            let mut destination = match given("-t") {
                Some(value) if !value.is_empty() => Some(value),
                _ => given("--target-directory"),
            };
            if destination.is_none() && operands.len() > 1 {
                destination = operands.pop();
            }
            let mut targets: Vec<RemovalTarget> = operands.into_iter().map(|token| RemovalTarget { token, scope: RemovalScope::SelfPath }).collect();
            if let Some(token) = destination {
                targets.push(RemovalTarget { token, scope: RemovalScope::Into });
            }
            (!targets.is_empty()).then_some(RemovalShape { verb: "옮기기", targets, unresolved_is_destructive: false })
        }
        "find" => find_removal_shape(args, os),
        "rsync" => rsync_removal_shape(args),
        _ => None,
    }
}

/// 경로를 비교 마디로 — Windows 는 ntpath 규칙(drive·UNC 머리, `/`·`\` 구분)으로 갈라 소문자로 접고, 다른 OS 는 `Path::components()`.
fn comparable_parts(path: &Path, os: Os) -> Vec<String> {
    if os == Os::Windows {
        let text = path.to_string_lossy().replace('/', "\\").to_lowercase();
        let (anchor, rest) = windows_anchor(&text);
        let mut parts = vec![anchor.to_string()];
        parts.extend(rest.split('\\').filter(|part| !part.is_empty() && *part != ".").map(str::to_string));
        return parts;
    }
    path.components()
        .filter(|component| *component != Component::CurDir)
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect()
}

/// ntpath `splitroot` 의 (drive+root, 나머지).
fn windows_anchor(path: &str) -> (&str, &str) {
    let bytes = path.as_bytes();
    if bytes.first() == Some(&b'\\') {
        if bytes.get(1) != Some(&b'\\') {
            return (&path[..1], &path[1..]);
        }
        let start = if path.get(..8).is_some_and(|head| head == "\\\\?\\unc\\") { 8 } else { 2 };
        let Some(first) = path.get(start..).and_then(|rest| rest.find('\\')).map(|at| at + start) else { return (path, "") };
        let Some(second) = path[first + 1..].find('\\').map(|at| at + first + 1) else { return (path, "") };
        return (&path[..second + 1], &path[second + 1..]);
    }
    let mut chars = path.char_indices();
    match (chars.next(), chars.next()) {
        (Some(_), Some((colon_at, ':'))) => {
            let after = colon_at + 1;
            let end = if path[after..].starts_with('\\') { after + 1 } else { after };
            (&path[..end], &path[end..])
        }
        _ => ("", path),
    }
}

/// `child` 가 `parent` 와 같거나 그 아래인가(`PurePath.is_relative_to`).
fn is_relative_to(child: &[String], parent: &[String]) -> bool {
    child.len() >= parent.len() && child[..parent.len()] == parent[..]
}

/// 삭제·이동 대상 하나가 건드리는 보호 대상 종류(여럿이면 slot, slot-git, shared 차례로 첫째).
pub fn protected_removal_kind(target: &Path, scope: RemovalScope, entries: &[(PathBuf, ProtectedKind)], os: Os) -> Option<ProtectedKind> {
    let target = comparable_parts(target, os);
    let mut kinds: Vec<ProtectedKind> = Vec::new();
    for (path, kind) in entries {
        let path = comparable_parts(path, os);
        let inside_internal = kind.is_internal() && is_relative_to(&target, &path);
        let hit = match scope {
            RemovalScope::SelfPath => target == path || is_relative_to(&path, &target) || inside_internal,
            RemovalScope::Contents => (path != target && is_relative_to(&path, &target)) || inside_internal,
            RemovalScope::Into => inside_internal,
        };
        if hit {
            kinds.push(*kind);
        }
    }
    kinds.into_iter().min()
}

/// 간단 명령이 (감싸는 명령 뒤의) 파일 삭제·이동 명령이면 그 argv.
pub fn shell_file_removal_argv(command: &[String], os: Os) -> Option<Vec<String>> {
    let start = command.iter().position(|value| !is_assignment(value))?;
    let is_removal = |value: &String| FILE_REMOVAL_COMMANDS.contains(&command_name(value, os).as_str());
    if COMMAND_WRAPPERS.contains(&command_name(&command[start], os).as_str()) {
        // 감싸는 명령의 옵션 문법은 넓다 — 뒤에서 처음 나오는 파일 명령을 실행 대상으로 본다.
        return (start + 1..command.len()).find(|candidate| is_removal(&command[*candidate])).map(|candidate| command[candidate..].to_vec());
    }
    is_removal(&command[start]).then(|| command[start..].to_vec())
}

/// 셸·해석기 코드 글 속 파일 삭제·이동 호출 argv(삭제 API 는 rm·mv 꼴로 옮긴다). `git rm` 처럼 git 낱말 바로 뒤(공백·탭만
/// 사이)의 삭제 명령 낱말은 내지 않는다(D5 좁은 규칙).
pub fn indirect_file_removal_argvs(text: &str, stdin_operands: bool, os: Os) -> Vec<Vec<String>> {
    let found: Vec<regex::Match> = INDIRECT_WORD.find_iter(text).collect();
    let words: Vec<String> = found.iter().map(|matched| normalize_path_notation(matched.as_str())).collect();
    // D5(좁은 규칙): 바로 앞 낱말이 `git` 이고 원문에서 사이가 공백·탭뿐인 삭제 명령 낱말은 git 의 하위 명령이다.
    let git_subcommand = |index: usize| {
        index > 0
            && command_name(&words[index - 1], os) == "git"
            && text[found[index - 1].end()..found[index].start()].chars().all(|c| c == ' ' || c == '\t')
    };
    let mut argvs = Vec::new();
    for (index, word) in words.iter().enumerate() {
        if INDIRECT_BOUNDARY.contains(&word.as_str()) {
            continue;
        }
        let end = (index + 1..words.len()).find(|end| INDIRECT_BOUNDARY.contains(&words[*end].as_str())).unwrap_or(words.len());
        let rest = &words[index + 1..end];
        let name = command_name(word, os);
        if FILE_REMOVAL_COMMANDS.contains(&name.as_str()) {
            if git_subcommand(index) {
                continue;
            }
            let mut argv = vec![word.clone()];
            argv.extend_from_slice(rest);
            if stdin_operands && PATH_REMOVAL_COMMANDS.contains(&name.as_str()) {
                argv.push(XARGS_OPERAND_PLACEHOLDER.to_string());
            }
            argvs.push(argv);
            continue;
        }
        if let Some(api) = FILE_REMOVAL_API.captures(word).and_then(|captures| captures.get(1)) {
            let verb = if FILE_MOVE_API_NAMES.contains(&api.as_str()) { "mv" } else { "rm" };
            let mut argv = vec![verb.to_string(), "--".to_string()];
            argv.extend_from_slice(rest);
            argvs.push(argv);
        }
    }
    argvs
}

// ── 지우기인가 (대상을 보지 않는 판정) ────────────────────────────────────

/// PowerShell 의 `Remove-Item` 이 파일이 아닌 것을 지우는 자리.
const POWERSHELL_SESSION_DRIVES: &[&str] = &["env:", "variable:", "function:", "alias:"];
/// `bash -c "bash -c …"` 처럼 따라 들어가는 깊이 상한.
const INNER_COMMAND_DEPTH: usize = 4;
const XARGS_VALUE_OPTIONS: &[&str] =
    &["-I", "-n", "-P", "-L", "-s", "-d", "-E", "-a", "--max-args", "--max-procs", "--max-lines", "--delimiter", "--arg-file"];

/// 그 셸에서 파일을 지우는 명령의 이름. bash 에서 PowerShell 과 cmd 의 이름(`ri`, `del` 따위)은 다른 프로그램일 수 있다.
pub fn deletion_names(shell: ShellName) -> &'static [&'static str] {
    match shell {
        ShellName::Bash => &["rm", "rmdir", "unlink", "shred"],
        ShellName::PowerShell | ShellName::Cmd | ShellName::Unknown => PATH_REMOVAL_COMMANDS,
    }
}

/// 셸 명령 글에서 파일을 지우는 첫 간단 명령의 글(없으면 None). 무엇을 지우는지는 보지 않는다. 명령 자리의 낱말만 보고, 인자와 따옴표 속
/// 글은 자료로 둔다.
pub fn deletion_command(command: &str, shell: ShellName, os: Os) -> Option<String> {
    shell.readings().iter().find_map(|syntax| Reader { syntax: *syntax, os, depth: 0 }.text(command))
}

/// heredoc 본문을 줄바꿈만 남기고 지운 글. 따옴표 속 `$(cat <<'EOF' … )` 의 본문도 지운다. 끝말 줄이 뒤에 없는 `<<` 는 자리 옮김 따위라 heredoc 으로
/// 보지 않는다.
fn without_heredocs(command: &str) -> String {
    if !command.contains("<<") {
        return command.to_string();
    }
    let lines: Vec<&str> = command.split_inclusive('\n').collect();
    // 끝말 후보(줄 끝을 뗀 글, 앞 탭까지 뗀 글)마다 줄 번호.
    let (mut whole, mut untabbed): (HashMap<&str, Vec<usize>>, HashMap<&str, Vec<usize>>) = Default::default();
    for (at, line) in lines.iter().enumerate() {
        let line = line.trim_end_matches(['\r', '\n']);
        whole.entry(line).or_default().push(at);
        untabbed.entry(line.trim_start_matches('\t')).or_default().push(at);
    }
    let mut output = String::with_capacity(command.len());
    let mut at = 0;
    while let Some(line) = lines.get(at) {
        output.push_str(line);
        at += 1;
        for (word, strip_tabs) in declared_heredocs(line) {
            let ends = if strip_tabs { &untabbed } else { &whole };
            let end = ends.get(word.as_str()).and_then(|found| found.get(found.partition_point(|end| *end < at)));
            if let Some(end) = end {
                output.push_str(&"\n".repeat(end + 1 - at));
                at = end + 1;
            }
        }
    }
    output
}

/// 줄이 여는 heredoc 의 (끝말, 앞 탭을 떼는가). 따옴표가 열린 채 끝난 줄은 마지막 명령 치환 속을 읽는다.
fn declared_heredocs(line: &str) -> Vec<(String, bool)> {
    let (found, unreadable) = heredoc_declarations(line);
    let inside = line.rfind("$(").map(|at| at + 2).max(line.rfind('`').map(|at| at + 1));
    match inside {
        Some(start) if unreadable => heredoc_declarations(&line[start..]).0,
        _ => found,
    }
}

/// 따옴표 밖의 홑 `&`(bash 의 뒤에서 돌리기, PowerShell 의 부르기)를 명령 구분으로 바꾼 글. 나누기는 이 기호를 모른다.
fn without_single_ampersands(command: &str, escape: char) -> String {
    let mut output = String::with_capacity(command.len());
    let (mut quote, mut previous) = (None, ' ');
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(mark) if c == mark => quote = None,
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c == '&' && !['&', '>', '<', '|'].contains(&previous) && !matches!(chars.peek(), Some('&' | '>' | '<')) => {
                output.push_str(" ; ");
                previous = c;
                continue;
            }
            _ => {}
        }
        output.push(c);
        previous = c;
        if c == escape && quote != Some('\'') {
            output.extend(chars.next());
        }
    }
    output
}

/// 글 하나를 읽는 문법과 깊이.
#[derive(Clone, Copy)]
struct Reader {
    syntax: Syntax,
    os: Os,
    depth: usize,
}

impl Reader {
    fn text(self, command: &str) -> Option<String> {
        let text = normalize_line_continuations(&without_heredocs(command), self.syntax);
        // 나눌 수 없는 글은 지우기 낱말이 있으면 지우기로 본다.
        let hidden = |text: &str| indirect_words(text).into_iter().find(|word| self.is_removal(word));
        let Ok(nested) = nested_commands(&text, self.syntax) else { return hidden(&text) };
        let powershell = self.syntax == Syntax::PowerShell;
        std::iter::once(text).chain(nested).find_map(|part| {
            let part = match self.syntax {
                Syntax::Cmd => part,
                Syntax::Bash | Syntax::PowerShell => without_single_ampersands(&strip_comments(&part, self.syntax), self.syntax.escape()),
            };
            match shell_segments(&part, self.syntax) {
                Some(parsed) => parsed.segments.iter().find_map(|segment| self.words(segment, powershell)),
                None => hidden(&part),
            }
        })
    }

    /// 다른 셸에 넘긴 글.
    fn inner(self, words: &[String], syntax: Syntax) -> Option<String> {
        (self.depth < INNER_COMMAND_DEPTH).then(|| Reader { syntax, depth: self.depth + 1, ..self }.text(&words.join(" ")))?
    }

    fn is_removal(self, word: &str) -> bool {
        let shell = match self.syntax {
            Syntax::Bash => ShellName::Bash,
            Syntax::PowerShell => ShellName::PowerShell,
            Syntax::Cmd => ShellName::Cmd,
        };
        deletion_names(shell).contains(&command_name(word, self.os).as_str())
    }

    /// 간단 명령 하나. `fed` 는 대상을 인자 없이 입력으로 받을 수 있는가(PowerShell 의 파이프, xargs).
    fn words(self, segment: &[String], fed: bool) -> Option<String> {
        let words: Vec<String> = without_redirections(segment).0.iter().map(|word| normalize_path_notation(word)).collect();
        let words = command_position(&words, self.syntax);
        let words = words.get(command_word_index(words, self.os)..)?;
        let (first, arguments) = words.split_first()?;
        let name = command_name(first, self.os);
        match name.as_str() {
            _ if self.is_removal(first) => {
                let on_files = self.syntax != Syntax::PowerShell || !removes_session_item(arguments);
                ((fed || !arguments.is_empty()) && on_files).then(|| words.join(" "))
            }
            "find" => self.find_deletes(arguments).then(|| words.join(" ")),
            "xargs" => {
                let mut at = 0;
                while let Some(word) = arguments.get(at).filter(|word| word.starts_with('-')) {
                    at += if XARGS_VALUE_OPTIONS.contains(&word.as_str()) { 2 } else { 1 };
                }
                self.words(arguments.get(at..)?, true)
            }
            "eval" | "iex" | "invoke-expression" => self.inner(arguments, self.syntax),
            "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => self.inner(posix_shell_text(arguments)?, Syntax::Bash),
            "powershell" | "pwsh" => self.inner(powershell_text(arguments)?, Syntax::PowerShell),
            "cmd" => self.inner(cmd_text(arguments)?, Syntax::Cmd),
            _ => None,
        }
    }

    /// `find` 의 식이 파일을 지우는가(`-delete`, 지우는 명령을 부르는 `-exec` 따위).
    fn find_deletes(self, expression: &[String]) -> bool {
        expression.iter().enumerate().any(|(at, token)| {
            token == "-delete"
                || (FIND_EXEC_ACTIONS.contains(&token.as_str()) && {
                    let command = &expression[at + 1..];
                    let end = command.iter().position(|word| matches!(word.as_str(), ";" | "+")).unwrap_or(command.len());
                    self.words(&command[..end], true).is_some()
                })
        })
    }
}

/// 예약어와 cmd 의 `if <조건>`, `for … do` 뒤의 낱말들.
fn command_position(mut words: &[String], syntax: Syntax) -> &[String] {
    while let Some(first) = words.first() {
        let skipped = match first.to_lowercase().as_str() {
            "if" if syntax == Syntax::Cmd => 1 + cmd_condition_words(&words[1..]),
            "for" if syntax == Syntax::Cmd => words.iter().position(|word| word.eq_ignore_ascii_case("do")).map_or(words.len(), |at| at + 1),
            word if RESERVED_WORDS.contains(&word) => 1,
            _ => break,
        };
        words = words.get(skipped..).unwrap_or_default();
    }
    words
}

/// cmd 의 `if` 뒤 조건의 낱말 수 — `[/i] [not]` 과, `exist 이름`, `a==b`, `a 견줌 b` 가운데 하나.
fn cmd_condition_words(words: &[String]) -> usize {
    let flags = words.iter().take_while(|word| ["/i", "not"].contains(&word.to_lowercase().as_str())).count();
    let condition = match words.get(flags).map(|word| word.to_lowercase()) {
        Some(word) if ["exist", "defined", "errorlevel"].contains(&word.as_str()) => 2,
        Some(word) if word.contains("==") => 1,
        _ => 3,
    };
    flags + condition
}

/// `Remove-Item Env:이름` 처럼 이 셸 안의 값만 지우는가.
fn removes_session_item(arguments: &[String]) -> bool {
    let target = arguments.iter().find(|word| !word.starts_with('-')).map(|word| word.to_lowercase());
    target.is_some_and(|target| POWERSHELL_SESSION_DRIVES.iter().any(|drive| target.starts_with(drive)))
        && !arguments.iter().any(|word| word.contains(','))
}

/// `sh -c <글>` 의 글. 스크립트 파일을 부르면 그 뒤의 `-c` 는 스크립트의 인자다.
fn posix_shell_text(arguments: &[String]) -> Option<&[String]> {
    let (mut at, mut inline) = (0, false);
    while let Some(word) = arguments.get(at).filter(|word| word.starts_with(['-', '+'])) {
        let short = !word.starts_with("--");
        inline |= short && word.starts_with('-') && word.contains('c');
        let takes_value = (short && word.ends_with(['o', 'O'])) || ["--rcfile", "--init-file"].contains(&word.as_str());
        at += if takes_value { 2 } else { 1 };
    }
    inline.then(|| arguments.get(at..at + 1))?
}

/// `powershell -Command <글>` 의 글. `-File` 뒤는 스크립트의 인자다.
fn powershell_text(arguments: &[String]) -> Option<&[String]> {
    let at = arguments.iter().position(|word| ["-c", "-f"].iter().any(|option| word.to_lowercase().starts_with(option)))?;
    arguments[at].to_lowercase().starts_with("-c").then(|| &arguments[at + 1..])
}

/// `cmd /c <글>` 의 글. Git Bash 에서는 `//c` 로 쓴다.
fn cmd_text(arguments: &[String]) -> Option<&[String]> {
    let switches = arguments.iter().take_while(|word| word.starts_with('/'));
    let at = switches.map(|word| word.to_lowercase()).position(|word| ["/c", "/k", "//c", "//k"].contains(&word.as_str()))?;
    Some(&arguments[at + 1..])
}

/// 글에 실행 폴더를 바꾸는 낱말(`cd`·`pushd`·`popd`·`chdir`, 앞뒤가 ASCII 낱말 글자가 아님)이 있는지.
fn changes_cwd(text: &str) -> bool {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    INDIRECT_CWD_CHANGERS.iter().any(|name| {
        text.match_indices(name).any(|(at, _)| {
            let before = text[..at].chars().next_back();
            let after = text[at + name.len()..].chars().next();
            !before.is_some_and(is_word) && !after.is_some_and(is_word)
        })
    })
}

/// 간접 실행 명령 인자 속 파일 삭제·이동 argv 와, 그 코드가 실행 폴더를 바꾸는지.
pub fn shell_indirect_file_removal_argvs(command: &[String], os: Os) -> (Vec<Vec<String>>, bool) {
    let index = command_word_index(command, os);
    let Some((name, arguments)) = indirect_executor(command, index, os) else { return (Vec::new(), false) };
    let text = arguments.join(" ");
    (indirect_file_removal_argvs(&text, name == "xargs", os), changes_cwd(&text))
}

/// 간단 명령 하나의 파일 삭제·이동 호출(직접 명령과 간접 실행 인자 속 호출) × 대상 저장소(글 차례, 겹침 없음).
pub fn shell_removal_calls(target_repos: &[PathBuf], cwd_certain: bool, command: &[String], os: Os) -> Vec<ShellGitInvocation> {
    let values: Vec<String> = command.iter().map(|value| normalize_path_notation(value)).collect();
    let mut argvs: Vec<(Vec<String>, bool)> = Vec::new();
    if let Some(direct) = shell_file_removal_argv(&values, os) {
        argvs.push((direct, cwd_certain));
    }
    let (indirect, moves_cwd) = shell_indirect_file_removal_argvs(&values, os);
    argvs.extend(indirect.into_iter().map(|argv| (argv, cwd_certain && !moves_cwd)));
    let mut repos: Vec<&PathBuf> = target_repos.iter().collect();
    repos.sort_by_key(|path| path.to_string_lossy().into_owned());
    repos.dedup_by_key(|path| path.to_string_lossy().into_owned());
    argvs
        .into_iter()
        .flat_map(|(argv, certain)| {
            repos.iter().map(move |repo| ShellGitInvocation { cwd: (*repo).clone(), argv: argv.clone(), certain, target_repo_certain: certain }).collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_string).collect()
    }

    fn shape(text: &str) -> Option<(&'static str, Vec<(String, &'static str)>, bool)> {
        file_removal_shape(&words(text), Os::Other)
            .map(|found| (found.verb, found.targets.into_iter().map(|target| (target.token, target.scope.as_str())).collect(), found.unresolved_is_destructive))
    }

    fn targets(pairs: &[(&str, &'static str)]) -> Vec<(String, &'static str)> {
        pairs.iter().map(|(token, scope)| (token.to_string(), *scope)).collect()
    }

    /// 줄마다 `셸 <탭> 지우기·아님·읽지 못함 <탭> 명령`(`\\n` 은 줄바꿈). 읽지 못함은 지우지만 지나보내는 꼴이다.
    const DELETION_CASES: &str = include_str!("../tests/data/deletion_cases.tsv");

    #[test]
    fn deletion_command_reads_only_command_positions() {
        let mut wrong = Vec::new();
        let mut counts = std::collections::BTreeMap::new();
        for line in DELETION_CASES.lines().filter(|line| !line.starts_with('#')) {
            let [shell, expected, command] = line.splitn(3, '\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
            let (shell, os) = match shell {
                "Bash" => (ShellName::Bash, Os::Other),
                "PowerShell" => (ShellName::PowerShell, Os::Windows),
                other => panic!("{other}"),
            };
            let found = deletion_command(&command.replace("\\n", "\n"), shell, os);
            *counts.entry(expected).or_insert(0) += 1;
            if found.is_some() != (expected == "지우기") {
                wrong.push(format!("{line} → {found:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        assert_eq!(counts.keys().copied().collect::<Vec<_>>(), ["아님", "읽지 못함", "지우기"]);
        assert_eq!(deletion_command("cd a && rm -r b", ShellName::Bash, Os::Other).as_deref(), Some("rm -r b"));
        // 지우지 않는 조각 셋을 어떤 차례로 이어도, 뒤에 지우기가 있을 때만 지우기다.
        let harmless = [
            "ts=$(date +%s)",
            "n=$((1 << 3))",
            "cat > a <<EOF\nit's (rm a) & rm b\nEOF",
            "cat <<-'EOF' | wc -l\n\trm \"a\n\tEOF",
            "msg=$(cat <<'EOF'\nrm a\nEOF\n)",
            "git commit -m \"$(cat <<'EOF'\nit's rm `x`\nEOF\n)\"",
            "sleep 5 &",
            "a 2>&1 | grep 'rm x' &",
            "echo \"a & rm b; $(date)\" it\\'s",
            "git rm a # it's & rm b",
            "echo `date` <<< 'rm a'",
        ];
        for first in harmless {
            for second in harmless {
                for third in harmless {
                    let text = [first, second, third].join("\n");
                    assert_eq!(deletion_command(&text, ShellName::Bash, Os::Other), None, "{text}");
                    for end in ["rm x", "true & rm x", "true && (rm x)", "echo $(rm x)"] {
                        assert_eq!(deletion_command(&format!("{text}\n{end}"), ShellName::Bash, Os::Other).as_deref(), Some("rm x"), "{text}\n{end}");
                    }
                }
            }
        }
        // 너무 깊은 글과 나눌 수 없는 글은 낱말이 있으면 지우기다.
        let deep = format!("{}rm x{}", "$(".repeat(20), ")".repeat(20));
        assert!(deletion_command(&deep, ShellName::Bash, Os::Other).is_some());
        assert!(deletion_command("rm 'x", ShellName::Bash, Os::Other).is_some());
        assert!(deletion_command("echo 'x", ShellName::Bash, Os::Other).is_none());
        for odd in ["", " ", ";", "&&", "|", "find", "find . -exec", "xargs -I", "bash -c", "bash -o", "cmd /c", "powershell -c", "eval", "-", "rm"] {
            for shell in ShellName::ALL {
                let _ = deletion_command(odd, shell, Os::Windows);
            }
        }
    }

    fn argvs(found: Vec<Vec<String>>) -> Vec<String> {
        found.into_iter().map(|argv| argv.join(" ")).collect()
    }

    /// 기대값은 Python 판 실측이고, 다른 곳은 D 번호·PM 확인 번호를 적었다.
    #[test]
    fn removal_shapes_and_protected_targets() {
        assert_eq!(shape("rm -rf a b"), Some(("지우기", targets(&[("a", "self"), ("b", "self")]), true)));
        assert_eq!(shape("rm"), None);
        assert_eq!(shape("unlink"), None);
        assert_eq!(shape("rm -- -rf"), Some(("지우기", targets(&[("-rf", "self")]), true)));
        assert_eq!(shape("mv a b c"), Some(("옮기기", targets(&[("a", "self"), ("b", "self"), ("c", "into")]), false)));
        assert_eq!(shape("mv -t /d a b"), Some(("옮기기", targets(&[("a", "self"), ("b", "self"), ("/d", "into")]), false)));
        assert_eq!(shape("mv a"), Some(("옮기기", targets(&[("a", "self")]), false)));
        assert_eq!(shape("mv --target-directory= a b"), Some(("옮기기", targets(&[("a", "self"), ("b", "self"), ("", "into")]), false)));
        assert_eq!(shape("find . -delete"), Some(("일괄 삭제", targets(&[(".", "contents")]), true)));
        assert_eq!(shape("find a b -name *.orig -delete"), None);
        assert_eq!(shape("find . -name .git -delete"), Some(("일괄 삭제", targets(&[(".", "contents")]), true)));
        assert_eq!(shape("find . -path */.git/* -delete"), Some(("일괄 삭제", targets(&[(".", "contents")]), true)));
        assert_eq!(shape("find . -name [z-a] -delete"), None);
        assert_eq!(shape("find -L . -maxdepth 2 -exec mv {} x +"), Some(("일괄 삭제", targets(&[(".", "contents")]), true)));
        assert_eq!(shape("find . -exec ls {} ;"), None);
        // D6: -iname 은 대소문자를 접어 대조한다(Python 은 None). -name 은 그대로.
        assert_eq!(shape("find . -iname *.REPOS -exec rm {} ;"), Some(("일괄 삭제", targets(&[(".", "contents")]), true)));
        assert_eq!(shape("find . -name *.REPOS -exec rm {} ;"), None);
        assert_eq!(shape("rsync -a --delete src/ dst/"), Some(("동기화 삭제", targets(&[("dst/", "contents")]), true)));
        assert_eq!(shape("rsync -a --remove-source-files a/ host:b/"), Some(("동기화 삭제", targets(&[("a/", "contents")]), true)));
        assert_eq!(shape("rsync -a --remove-source-files a/ b/ c/"), Some(("동기화 삭제", targets(&[("a/", "contents"), ("b/", "contents")]), true)));
        assert_eq!(shape("rsync --del a b"), Some(("동기화 삭제", targets(&[("b", "contents")]), true)));
        assert_eq!(shape("rsync -e ssh a host:b"), None);
        // PM 확인 2: PowerShell·cmd 삭제 이름(D7 접기와 함께).
        assert_eq!(shape("Remove-Item -Recurse -Force work/code_1"), Some(("지우기", targets(&[("work/code_1", "self")]), true)));
        assert_eq!(shape("rd /s /q slot"), Some(("지우기", targets(&[("/s", "self"), ("/q", "self"), ("slot", "self")]), true)));
        assert_eq!(shape("RM.exe x"), Some(("지우기", targets(&[("x", "self")]), true)), "D7");

        let direct = |text: &str| shell_file_removal_argv(&words(text), Os::Other).map(|argv| argv.join(" "));
        assert_eq!(direct("FOO=1 rm -rf x"), Some("rm -rf x".into()));
        assert_eq!(direct("env -i rm x"), Some("rm x".into()));
        assert_eq!(direct("env -i ls"), None);
        assert_eq!(direct("nohup find . -delete"), Some("find . -delete".into()));
        assert_eq!(direct("echo rm"), None);
        assert_eq!(direct("A=1"), None);

        let indirect = |text: &str, stdin: bool| argvs(indirect_file_removal_argvs(text, stdin, Os::Other));
        assert_eq!(indirect("import shutil; shutil.rmtree('w')", false), ["rm -- w"]);
        assert_eq!(indirect("rm -rf a; ls | rm b", true), ["rm -rf a $XARGS", "rm b $XARGS"]);
        assert_eq!(indirect("os.rename(a,b)", false), ["mv -- a b"]);
        // D5(좁은 규칙): git 바로 뒤 rm 은 git 하위 명령이다(Python 은 `rm --cached`).
        assert!(indirect("printf a | git rm --cached", false).is_empty());
        assert_eq!(indirect("C:\\x\\rm.exe y", false), ["C:/x/rm.exe y"], "D7(Python 은 없음)");
        // 낱말 나누기의 공백은 Python str 의 공백 집합이다(U+001C 도 나눈다).
        assert_eq!(indirect_words("rm\x1cx\u{3000}y"), ["rm", "x", "y"]);
        assert_eq!(indirect_words("a;b)c\n[d],e'f\"g`h"), ["a", ";", "b", ")", "c", "\n", "d", "]", "e", "f", "g", "h"]);

        let shell = |text: &str| {
            let (found, moves) = shell_indirect_file_removal_argvs(&words(text), Os::Other);
            (argvs(found), moves)
        };
        assert_eq!(shell("bash -c rm -rf x"), (vec!["rm -rf x".to_string()], false));
        assert_eq!(shell("xargs rm -rf"), (vec!["rm -rf $XARGS".to_string()], false));
        assert_eq!(shell("sh -c cd /x && rm y"), (vec!["rm y".to_string()], true));
        assert_eq!(shell("python3 -c os.remove(x)"), (vec!["rm -- x".to_string()], false));
        assert_eq!(shell("ls -la"), (vec![], false));
        assert_eq!(shell("sh -c xcd; rm y"), (vec!["rm y".to_string()], false));
        assert!(is_file_removal_word("Remove-Item", Os::Other) && is_file_removal_word("fs.rmSync", Os::Other) && !is_file_removal_word("ls", Os::Other));

        // 호출: 대상 저장소 글 차례 × argv, 간접 실행이 폴더를 바꾸면 불확실.
        let repos = [PathBuf::from("/b"), PathBuf::from("/a"), PathBuf::from("/a")];
        let calls = shell_removal_calls(&repos, true, &words("rm C:\u{E000}x y"), Os::Other);
        assert_eq!(calls.iter().map(|call| (call.cwd.clone(), call.argv.join(" "), call.certain)).collect::<Vec<_>>(), [
            (PathBuf::from("/a"), "rm C:/x y".to_string(), true),
            (PathBuf::from("/b"), "rm C:/x y".to_string(), true),
        ]);
        let calls = shell_removal_calls(&repos[1..2], true, &words("sh -c cd /x && rm y"), Os::Other);
        assert_eq!(calls.iter().map(|call| (call.argv.join(" "), call.certain, call.target_repo_certain)).collect::<Vec<_>>(), [("rm y".to_string(), false, false)]);

        // 보호 대상(posix): Python 실측 8행.
        let home = PathBuf::from("/h");
        let entries = [(home.join("work/code_1"), ProtectedKind::Slot), (home.join("work/code_1/.git"), ProtectedKind::SlotGit), (home.join(".repos"), ProtectedKind::Shared)];
        let kind = |target: &str, scope: RemovalScope, os: Os| protected_removal_kind(Path::new(target), scope, &entries, os).map(ProtectedKind::as_str);
        use RemovalScope::{Contents, Into, SelfPath};
        for (target, scope, expected) in [
            ("/h/work/code_1", SelfPath, Some("slot")),
            ("/h/work", Contents, Some("slot")),
            ("/h/work/code_1/build", SelfPath, None),
            ("/h/work/code_1/.git/x", Into, Some("slot-git")),
            ("/h/.repos/x", SelfPath, Some("shared")),
            ("/h/work/code_1", Contents, Some("slot-git")),
            ("/h", SelfPath, Some("slot")),
            ("/h/work/code_1/.git", Contents, Some("slot-git")),
        ] {
            assert_eq!(kind(target, scope, Os::Other), expected, "{target} {scope:?}");
        }
        assert_eq!(kind("/H/work/code_1", SelfPath, Os::Other), None, "posix 는 대소문자를 가린다");
        // Windows(ntpath, 대소문자 접기): 설계 7장 5행.
        let win = [(PathBuf::from("C:/h/work/code_1"), ProtectedKind::Slot), (PathBuf::from("C:/h/work/code_1/.git"), ProtectedKind::SlotGit), (PathBuf::from("C:/h/.repos"), ProtectedKind::Shared)];
        let wkind = |target: &str, scope: RemovalScope| protected_removal_kind(Path::new(target), scope, &win, Os::Windows).map(ProtectedKind::as_str);
        assert_eq!(wkind("c:/H/WORK/CODE_1", SelfPath), Some("slot"));
        assert_eq!(wkind("C:\\h\\work", Contents), Some("slot"));
        assert_eq!(wkind("C:/h/.REPOS/x", SelfPath), Some("shared"));
        assert_eq!(wkind("C:/h/work/code_1/build", SelfPath), None);
        assert_eq!(wkind("C:/h/work/code_1/.GIT/x", Into), Some("slot-git"));
        assert_eq!(wkind("D:/h/work/code_1", SelfPath), None);
        assert_eq!(ProtectedKind::Slot.form(), ("슬롯 폴더", GuardCase::SlotRemove));
        assert_eq!(ProtectedKind::Shared.form(), ("공용 저장소(.repos)", GuardCase::AskUser));
    }

    /// F-001(D5 좁은 규칙): git 바로 뒤(공백·탭만 사이)의 rm 만 삭제 호출이 아니다. 백틱·따옴표·이음 기호·줄바꿈을 사이에 둔
    /// rm 과 git 하위 명령이 실행하는 rm 은 그대로 낸다.
    #[test]
    fn git_subcommand_rm_is_not_file_removal() {
        let indirect = |text: &str, stdin: bool| argvs(indirect_file_removal_argvs(text, stdin, Os::Other));
        assert!(indirect("git rm --cached", true).is_empty());
        assert!(indirect("git  rm --cached x", false).is_empty());
        assert!(indirect("git\trm -r x", false).is_empty());
        let slot = "rm -rf /h/work/code_1";
        for text in [
            "git log `rm -rf /h/work/code_1`",
            "git rebase --exec \"rm -rf /h/work/code_1\"",
            "git -C x rebase --exec \"rm -rf /h/work/code_1\"",
            "git bisect run rm -rf /h/work/code_1",
            "git rm x; rm -rf /h/work/code_1",
            "git rm x && rm -rf /h/work/code_1",
            "git rm x\nrm -rf /h/work/code_1",
            "git\nrm -rf /h/work/code_1",
        ] {
            assert!(indirect(text, false).iter().any(|argv| argv == slot), "{text:?}: {:?}", indirect(text, false));
        }
        assert_eq!(indirect("git log $(rm -rf /h/work/code_1)", false), [slot], "$ 는 git 과 rm 사이 낱말");
        let (found, moves) = shell_indirect_file_removal_argvs(&words("xargs git rm --cached"), Os::Other);
        assert!(found.is_empty() && !moves);
    }

    /// F-002: find 는 식을 왼쪽부터 평가하므로 삭제 동작 뒤의 이름 식은 대상을 좁히지 않는다. bash 판독(`\;` 는 낱말, D8)부터
    /// 삭제 형태까지 차례로 부른다.
    #[test]
    fn find_name_predicate_after_removal_action_does_not_narrow() {
        use crate::shell_read::{shell_segments, without_redirections, Syntax};
        let shape_of = |command: &str| {
            let read = shell_segments(command, Syntax::Bash).expect("판독");
            assert_eq!(read.segments.len(), 1, "{command:?}");
            let (cleaned, _) = without_redirections(&read.segments[0]);
            let argv = shell_file_removal_argv(&cleaned, Os::Other).expect("find argv");
            file_removal_shape(&argv, Os::Other).map(|found| (found.verb, found.targets.into_iter().map(|target| (target.token, target.scope.as_str())).collect::<Vec<_>>()))
        };
        let whole = Some(("일괄 삭제", targets(&[("/h/work/code_1", "contents")])));
        for command in [
            "find /h/work/code_1 -exec rm -rf {} \\; -name foo",
            "find /h/work/code_1 -exec rm -rf {} ';' -name foo",
            "find /h/work/code_1 -execdir rm -rf {} \\; -path x",
            "find /h/work/code_1 -ok rm -rf {} \\; -name foo",
            "find /h/work/code_1 -exec mv {} /tmp/x \\; -name foo",
            "find /h/work/code_1 -exec rm -rf {} + -name foo",
            "find /h/work/code_1 -delete -name foo",
        ] {
            assert_eq!(shape_of(command), whole, "{command:?}");
        }
        assert_eq!(shape_of("find /h/work/code_1 -name foo -exec rm -rf {} \\;"), None);
        assert_eq!(shape_of("find . -name '*.orig' -delete"), None);
    }

    /// F-003(설계 16장): 실제 Windows 경로 값(드라이브 뿌리에 `join` 으로 붙인 마디)과 `Os::CURRENT` 로 보호 대상을 비교한다.
    #[cfg(windows)]
    #[test]
    fn real_windows_paths_compare_by_ntpath_rules() {
        let home = PathBuf::from("C:\\h");
        let slot = home.join("work").join("code_1");
        let entries = [(slot.clone(), ProtectedKind::Slot), (slot.join(".git"), ProtectedKind::SlotGit), (home.join(".repos"), ProtectedKind::Shared)];
        let kind = |target: &str, scope: RemovalScope| protected_removal_kind(Path::new(target), scope, &entries, Os::CURRENT);
        assert_eq!(Os::CURRENT, Os::Windows);
        assert_eq!(kind("C:/H/work/CODE_1", RemovalScope::SelfPath), Some(ProtectedKind::Slot));
        assert_eq!(kind("c:\\h\\work", RemovalScope::Contents), Some(ProtectedKind::Slot));
        assert_eq!(kind("C:/h/.REPOS/x", RemovalScope::SelfPath), Some(ProtectedKind::Shared));
    }

}
