//! git 명령 판정 규칙 (ADR-0117).
//!
//! 막는 git 명령과 대신할 `pm` 명령의 종류, 거절의 경우와 글, 사용자 1회 허용 표시, 허용을 지어낸 글의 판정, 인자 해석. 대상 폴더와 실제 명령 줄은
//! 가드(`pm_infra::guard`)가 정한다.

use pm_pycompat::pyjson::JValue;
use regex::Regex;
use std::sync::LazyLock;

/// 멈춤 거부 문구의 첫 줄.
pub const GUARD_STOP_LINE: &str = "다른 명령으로 같은 일을 하지 마라. 여기서 멈추고 사용자에게 물어라.";

/// 허용 기록 폴더 이름(글자를 나눠 적는다. 이 이름이 든 도구 입력은 실제 가드가 막는다).
pub const GRANT_DIR_NAME: &str = concat!("git", "-gr", "ants");

/// 엔진이 사용자에게 보이는 허용 줄의 머리.
pub const GRANT_HEAD: &str = "git 허용:";

static GRANT_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*git[ \t]+허용[ \t]*:[ \t]*(.*?)[ \t]*$").expect("상수 정규식"));
static GRANT_MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"git[ \t]+허용[ \t]*:").expect("상수 정규식"));

/// 판정.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Ok,
    Warn,
    Deny,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Ok => "ok",
            Verdict::Warn => "warn",
            Verdict::Deny => "deny",
        }
    }
}

/// 거부 경우 — 다음 행동을 고르는 키. 사용자 1회 허용으로 풀 수 있는 경우는 `AskUser` 와 `HandGit` 이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardCase {
    /// 손으로 부른 git. 대신할 명령은 까닭에 적는다.
    HandGit,
    /// 저장소의 `ask` 칸에 적은 명령.
    Ask,
    FolderUnknown,
    SlotRemove,
    AskUser,
    GrantForgery,
    SlotNoTask,
    SlotNotOwned,
    /// 서브에이전트의 슬롯 쓰기·task 열기 거부.
    DelegatedTask,
    /// 열린 todo 없이 파일을 고치려는 경우.
    NoOpenTodo,
}

pub const ASK_USER_LINE: &str = "사용자에게 이 명령을 실행할지 묻는다. 허용하면 사용자가 `git 허용: <명령 원문>` 한 줄을 보낸 뒤 같은 명령을 그대로 한 번 다시 실행한다.";

impl GuardCase {
    pub fn as_str(self) -> &'static str {
        match self {
            GuardCase::FolderUnknown => "folder-unknown",
            GuardCase::HandGit => "hand-git",
            GuardCase::Ask => "ask",
            GuardCase::SlotRemove => "slot-remove",
            GuardCase::AskUser => "ask-user",
            GuardCase::GrantForgery => "grant-forgery",
            GuardCase::SlotNoTask => "slot-no-task",
            GuardCase::SlotNotOwned => "slot-not-owned",
            GuardCase::DelegatedTask => "delegated-task",
            GuardCase::NoOpenTodo => "no-open-todo",
        }
    }

    /// 다음 행동 한 줄. 손 git 과 `ask` 는 까닭에 대신할 명령이 있어 없다.
    pub fn action_line(self) -> Option<&'static str> {
        Some(match self {
            GuardCase::HandGit | GuardCase::Ask => return None,
            GuardCase::FolderUnknown => "대상 폴더를 절대경로로 적어 다시 실행한다(git 은 `git -C <절대경로> …`).",
            GuardCase::SlotRemove => "사용자에게 슬롯 제거 승인을 묻고, 승인하면 `pm config worktree remove <slot> --user-ack <slot>` 로 지운다.",
            GuardCase::AskUser => ASK_USER_LINE,
            GuardCase::GrantForgery => {
                "허용 줄·허용 기록은 사용자 입력으로만 만든다. 필요하면 사용자에게 `git 허용: <명령 원문>` 입력을 요청한다."
            }
            GuardCase::SlotNoTask => {
                "이 세션이 연 task 가 없거나 여럿이다. `pm bootstrap --task <task>` 으로 이 세션이 쓸 task 하나를 연 뒤(이 세션이 연 다른 task 는 닫힌다) 그 task 가 잡은 슬롯에서 한다."
            }
            GuardCase::SlotNotOwned => {
                "이 세션 task 가 잡은 슬롯에서만 쓴다. 잡은 슬롯이 없으면 `pm config alloc <repo> --task <task>` 으로 잡는다."
            }
            GuardCase::DelegatedTask => {
                "위임받은 에이전트는 task 를 열거나(`pm bootstrap`) 슬롯을 잡지(`pm config alloc`) 않는다. 이 거부 사유를 그대로 위임한 PM 에게 돌려주고, PM 이 task 를 열거나 슬롯을 잡은 뒤 다시 위임받는다."
            }
            GuardCase::NoOpenTodo => {
                "지금 하는 일을 먼저 등록한다 — `pm config task todo add <task> <할 일 한 줄>`. 목록은 `pm config task todo list <task>`, 끝낸 것은 `pm config task todo done <task> <ID>`."
            }
        })
    }

    /// 서브에이전트 호출(`main_thread` 거짓)이면 주 세션 전용 경우(`slot-no-task`·`slot-not-owned`)를 `delegated-task` 로 바꾼다.
    pub fn for_thread(self, main_thread: bool) -> GuardCase {
        if !main_thread && matches!(self, GuardCase::SlotNoTask | GuardCase::SlotNotOwned) {
            return GuardCase::DelegatedTask;
        }
        self
    }
}

/// 판정 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judgment {
    pub verdict: Verdict,
    pub case: Option<GuardCase>,
    pub reason: String,
}

/// 서브커맨드 인자를 git parse-options 규칙으로 푼 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitArguments {
    /// (옵션 이름, 값) — 묶음(`-fd`)은 낱개로, `--옵션=값`·값 받는 옵션은 값과 함께.
    pub options: Vec<(String, Option<String>)>,
    pub operands: Vec<String>,
    /// `--` 뒤 경로. `--` 가 없으면 None.
    pub paths: Option<Vec<String>>,
}

/// 인자 해석. `short_values` 는 값 받는 짧은 옵션 글자, `long_values` 는 값 받는 긴 옵션. operand 가 `stop_after_operands` 개가
/// 되면 나머지는 모두 operand(실행 명령 뒤 인자는 git 옵션이 아니다).
pub fn git_arguments(args: &[String], short_values: &str, long_values: &[&str], stop_after_operands: Option<usize>) -> GitArguments {
    let mut options: Vec<(String, Option<String>)> = Vec::new();
    let mut operands: Vec<String> = Vec::new();
    let mut paths = None;
    let mut i = 0;
    while i < args.len() {
        let token = &args[i];
        if token == "--" {
            paths = Some(args[i + 1..].to_vec());
            break;
        }
        if token.starts_with("--") {
            match token.split_once('=') {
                Some((name, value)) => options.push((name.to_string(), Some(value.to_string()))),
                None if long_values.contains(&token.as_str()) && i + 1 < args.len() => {
                    i += 1;
                    options.push((token.clone(), Some(args[i].clone())));
                }
                None => options.push((token.clone(), None)),
            }
        } else if token.starts_with('-') && token.chars().count() > 1 {
            let cluster: Vec<char> = token.chars().skip(1).collect();
            for (position, c) in cluster.iter().enumerate() {
                if !short_values.contains(*c) {
                    options.push((format!("-{c}"), None));
                    continue;
                }
                // 값 받는 옵션은 묶음의 나머지를, 나머지가 없으면 다음 낱말을 값으로 삼는다.
                let mut rest: String = cluster[position + 1..].iter().collect();
                if rest.is_empty() && i + 1 < args.len() {
                    i += 1;
                    rest = args[i].clone();
                }
                options.push((format!("-{c}"), (!rest.is_empty()).then_some(rest)));
                break;
            }
        } else {
            operands.push(token.clone());
            if stop_after_operands == Some(operands.len()) {
                operands.extend_from_slice(&args[i + 1..]);
                break;
            }
        }
        i += 1;
    }
    GitArguments { options, operands, paths }
}

/// 옵션이 주어졌는지. git 처럼 긴 옵션의 앞부분(`--har`)도 같은 옵션으로 본다(모호하면 git 이 실패하므로 파괴 쪽으로 읽어도
/// 실행되지 않는다).
pub fn option_given(arguments: &GitArguments, names: &[&str]) -> bool {
    arguments.options.iter().any(|(given, _)| {
        names.iter().any(|name| given == name || (name.starts_with("--") && given.chars().count() > 2 && name.starts_with(given.as_str())))
    })
}

/// 손 git 대신 할 일의 종류. 명령 줄은 가드가 대상 폴더와 기록으로 채운다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Instead {
    Submit,
    Remove,
    Move,
    Push,
    Tag,
    Merge,
    Rebase,
    /// 하다 만 재배치나 합침을 잇는다.
    GoOn,
    /// 하다 만 것을 되돌린다.
    CallOff,
    Receive,
    Branch,
    Switch,
    AddFolder,
    RemoveFolder,
    PruneFolders,
    /// 꺼낼 폴더를 더한다.
    Folders,
    /// 안쪽 저장소를 맞춘다.
    Inner,
    /// 고친 것을 버린다.
    Undo,
    /// 대신할 명령이 없는 일의 이름.
    Nothing(&'static str),
}

/// 막는 git 명령. `lost` 는 되돌릴 수 없는 꼴이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandGit {
    pub instead: Instead,
    pub lost: bool,
}

const REMOVE_BRANCH: Instead = Instead::Nothing("브랜치 지우기와 이름 바꾸기");
const REWRITE: Instead = Instead::Nothing("이력을 다시 쓰거나 되찾을 기록을 지우기");
const MOVE_REF: Instead = Instead::Nothing("ref 직접 옮기기");
const MOVE_FOLDER: Instead = Instead::Nothing("작업 폴더 옮기기");
const CHANGE_INNER: Instead = Instead::Nothing("안쪽 저장소를 더하거나 떼기");

/// 구현 20.3절의 표. 지나가는 꼴이면 None. `submodule foreach` 는 지나가고, 안에서 도는 git 은 부르는 쪽이 읽는다.
pub fn hand_git(subcommand: &str, args: &[String]) -> Option<HandGit> {
    if args.first().is_some_and(|first| matches!(first.as_str(), "-h" | "--help")) {
        return None;
    }
    let parse = |short: &str, long: &[&str]| git_arguments(args, short, long, None);
    let plain = parse("", &["--pathspec-from-file"]);
    let given = |names: &[&str]| option_given(&plain, names);
    let stop = |instead: Instead, lost: bool| Some(HandGit { instead, lost });
    let dry_run = given(&["-n", "--dry-run"]);
    match subcommand {
        "add" | "stage" if !dry_run => stop(Instead::Submit, false),
        "commit" => {
            // `-n` 은 훅을 건너뛰는 선택지다.
            let values = ["--message", "--file", "--author", "--date", "--template", "--trailer", "--fixup", "--squash", "--reuse-message", "--reedit-message", "--cleanup", "--pathspec-from-file"];
            if option_given(&parse("mFCct", &values), &["--dry-run"]) { None } else { stop(Instead::Submit, false) }
        }
        "reset" if given(&["--hard", "--merge", "--keep"]) => stop(Instead::Undo, true),
        "reset" => stop(Instead::Submit, false),
        "restore" => {
            let parsed = parse("s", &["--source", "--pathspec-from-file"]);
            let staged = option_given(&parsed, &["-S", "--staged"]) && !option_given(&parsed, &["-W", "--worktree"]);
            stop(if staged { Instead::Submit } else { Instead::Undo }, !staged)
        }
        "checkout" => {
            let parsed = parse("bB", &["--orphan", "--pathspec-from-file"]);
            if option_given(&parsed, &["-b", "-B", "--orphan", "-t", "--track"]) {
                return stop(Instead::Branch, option_given(&parsed, &["-f", "--force", "-B"]));
            }
            let paths = parsed.paths.is_some() || parsed.operands.len() > 1;
            if paths || option_given(&parsed, &["-f", "--force", "-p", "--patch", "-m", "--merge", "--ours", "--theirs", "--pathspec-from-file"]) {
                return stop(Instead::Undo, true);
            }
            if parsed.operands.is_empty() && parsed.options.is_empty() {
                return None;
            }
            // 낱말 하나는 브랜치일 수도 고친 파일일 수도 있다.
            let maybe_path = parsed.operands.iter().any(|word| word != "-") && !option_given(&parsed, &["--detach"]);
            stop(Instead::Switch, maybe_path)
        }
        "switch" => {
            let parsed = parse("cC", &["--create", "--force-create", "--orphan"]);
            let forced = option_given(&parsed, &["-f", "--force", "--discard-changes", "-m", "--merge"]);
            if option_given(&parsed, &["-c", "-C", "--create", "--force-create", "--orphan", "-t", "--track"]) {
                return stop(Instead::Branch, forced || option_given(&parsed, &["-C", "--force-create"]));
            }
            stop(if forced { Instead::Undo } else { Instead::Switch }, forced)
        }
        "rm" if !dry_run => stop(Instead::Remove, given(&["-f", "--force"])),
        "mv" if !dry_run => stop(Instead::Move, given(&["-f", "--force"])),
        "clean" if !option_given(&parse("e", &["--exclude"]), &["-n", "--dry-run"]) => stop(Instead::Remove, true),
        "stash" => match parse("m", &["--message", "--pathspec-from-file"]).operands.first().map(String::as_str) {
            Some("list" | "show") => None,
            found => stop(Instead::Submit, matches!(found, Some("drop" | "clear"))),
        },
        "apply" if given(&["--apply"]) || !given(&["--check", "--stat", "--numstat", "--summary"]) => stop(Instead::Submit, false),
        "am" | "rebase" if given(&["--show-current-patch"]) => None,
        "rebase" | "merge" if given(&["--continue"]) => stop(Instead::GoOn, false),
        "rebase" if given(&["--abort", "--quit"]) => stop(Instead::CallOff, false),
        "merge" if given(&["--abort", "--quit"]) => stop(Instead::CallOff, true),
        "cherry-pick" | "revert" | "am" => stop(Instead::Submit, given(&["--abort", "--quit"])),
        "merge" => stop(Instead::Merge, false),
        "rebase" => stop(Instead::Rebase, false),
        "pull" => stop(Instead::Receive, false),
        "push" => push_form(args),
        "tag" => tag_form(args),
        "branch" => branch_form(args),
        "worktree" => {
            let parsed = parse("bB", &["--orphan", "--reason", "--expire"]);
            match parsed.operands.first().map(String::as_str) {
                Some("add") => stop(Instead::AddFolder, false),
                Some("remove") => stop(Instead::RemoveFolder, true),
                Some("move") => stop(MOVE_FOLDER, true),
                Some("prune") if !option_given(&parsed, &["-n", "--dry-run"]) => stop(Instead::PruneFolders, true),
                _ => None,
            }
        }
        "sparse-checkout" => match plain.operands.first().map(String::as_str) {
            None | Some("list" | "check-rules" | "help") => None,
            _ if given(&["-h", "--help"]) => None,
            _ => stop(Instead::Folders, false),
        },
        "submodule" => {
            // `foreach` 뒤의 옵션은 안에서 도는 명령의 것이다.
            let foreach = git_arguments(args, "", &["--path"], Some(1)).operands.first().is_some_and(|first| first == "foreach");
            let parsed = parse("", &["--path"]);
            match parsed.operands.first().map(String::as_str) {
                _ if foreach => None,
                None | Some("status" | "summary" | "help") => None,
                _ if option_given(&parsed, &["-h", "--help"]) => None,
                Some("add") => stop(CHANGE_INNER, false),
                Some("deinit") => stop(CHANGE_INNER, true),
                _ => stop(Instead::Inner, false),
            }
        }
        "update-ref" => stop(MOVE_REF, true),
        "symbolic-ref" => {
            let parsed = parse("m", &["--message"]);
            if option_given(&parsed, &["-d", "--delete"]) || parsed.operands.len() > 1 { stop(MOVE_REF, true) } else { None }
        }
        "filter-branch" => stop(REWRITE, true),
        "reflog" if plain.operands.first().is_some_and(|first| first == "expire") && !dry_run => stop(REWRITE, true),
        "gc" if plain.options.iter().any(|(name, value)| name == "--prune" && value.as_deref() != Some("never")) => stop(REWRITE, true),
        "fetch" if !given(&["--dry-run"]) && forced_fetch(&plain) => stop(REWRITE, true),
        "read-tree" | "checkout-index" => stop(Instead::Submit, given(&["--reset", "-u", "-f", "--force"])),
        _ => None,
    }
}

/// 이 PC 의 브랜치를 강제로 옮기는 fetch 인가. 추적 ref 로 받는 것은 아니다.
fn forced_fetch(parsed: &GitArguments) -> bool {
    let all = option_given(parsed, &["-f", "--force"]);
    parsed.operands.iter().filter(|word| all || word.starts_with('+')).filter_map(|word| word.split_once(':')).any(|(_, to)| !to.is_empty() && (to.starts_with("refs/heads/") || !to.starts_with("refs/")))
}

fn push_form(args: &[String]) -> Option<HandGit> {
    let parsed = git_arguments(args, "o", &["--repo", "--receive-pack", "--exec", "--push-option"], None);
    if option_given(&parsed, &["-n", "--dry-run"]) {
        return None;
    }
    let tag = option_given(&parsed, &["--tags", "--follow-tags"]) || parsed.operands.iter().any(|word| word == "tag" || word.contains("refs/tags/"));
    let lost = option_given(&parsed, &["-f", "--force", "--force-with-lease", "--mirror", "-d", "--delete", "--prune"])
        || parsed.operands.iter().any(|operand| operand.starts_with(['+', ':']));
    Some(HandGit { instead: if tag { Instead::Tag } else { Instead::Push }, lost })
}

fn tag_form(args: &[String]) -> Option<HandGit> {
    let values = ["--message", "--file", "--local-user", "--sort", "--format", "--points-at", "--trailer", "--cleanup"];
    let parsed = git_arguments(args, "mFu", &values, None);
    if option_given(&parsed, &["-d", "--delete"]) {
        return Some(HandGit { instead: Instead::Tag, lost: true });
    }
    let listing = option_given(&parsed, &["-l", "--list", "-v", "--verify", "-n", "--contains", "--no-contains", "--merged", "--no-merged", "--points-at"]);
    (!listing && !parsed.operands.is_empty()).then(|| HandGit { instead: Instead::Tag, lost: option_given(&parsed, &["-f", "--force"]) })
}

fn branch_form(args: &[String]) -> Option<HandGit> {
    let parsed = git_arguments(args, "u", &["--set-upstream-to", "--sort", "--format", "--points-at"], None);
    if option_given(&parsed, &["-d", "-D", "--delete", "-m", "-M", "--move"]) {
        return Some(HandGit { instead: REMOVE_BRANCH, lost: true });
    }
    let force = option_given(&parsed, &["-f", "--force", "-C"]);
    if option_given(&parsed, &["-c", "-C", "--copy"]) {
        return Some(HandGit { instead: Instead::Branch, lost: force });
    }
    // git 은 --list·필터 옵션이 있거나 operand 가 없을 때만 목록 모드다(`-v`·`-a` 는 아님).
    let listing = option_given(&parsed, &["-l", "--list", "--contains", "--no-contains", "--merged", "--no-merged", "--points-at"]);
    let other_mode = option_given(&parsed, &["-u", "--set-upstream-to", "--unset-upstream", "--edit-description", "--show-current"]);
    (!parsed.operands.is_empty() && !listing && !other_mode).then_some(HandGit { instead: Instead::Branch, lost: force })
}

/// 멈춤 지시 첫 줄(폴더만 다시 적으면 되는 거절에는 없다) + 경우별 다음 행동 한 줄씩(겹침은 처음 하나) + 메모 + `거부한 호출: {detail}`.
pub fn guard_stop_reason(cases: &[GuardCase], detail: &str, notes: &[String]) -> String {
    let asks = cases.iter().any(|case| *case != GuardCase::FolderUnknown);
    let mut lines: Vec<String> = asks.then(|| GUARD_STOP_LINE.to_string()).into_iter().collect();
    let mut seen: Vec<GuardCase> = Vec::new();
    for case in cases {
        if !seen.contains(case) {
            seen.push(*case);
            lines.extend(case.action_line().map(str::to_string));
        }
    }
    lines.extend(notes.iter().cloned());
    lines.push(format!("거부한 호출: {detail}"));
    lines.join("\n")
}

/// 글에 사용자 1회 허용 줄(줄 머리 표시)이 있는가.
pub fn has_grant_line(text: &str) -> bool {
    GRANT_LINE.is_match(text)
}

/// 허용 줄마다 명령 원문(앞뒤 공백·탭을 뗀 값).
pub fn grant_lines(text: &str) -> Vec<String> {
    GRANT_LINE.captures_iter(text).filter_map(|captures| captures.get(1)).map(|value| value.as_str().to_string()).collect()
}

/// 허용 명령 원문이 셸 확장 없는 한 명령 단독 호출이 아니다(Python `GitGrantShapeError`, `ValueError` 의 하위).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantShapeError(pub String);

impl std::fmt::Display for GrantShapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GrantShapeError {}

pub fn grant_forgery_judgment(detail: String) -> Judgment {
    Judgment { verdict: Verdict::Deny, case: Some(GuardCase::GrantForgery), reason: detail }
}

/// 셸 명령에 허용 표시나 허용 기록 폴더 이름이 있으면 위조 시도 판정(역사선은 `/` 로, 따옴표는 지우고 본다).
pub fn grant_forgery_in_command(command: &str) -> Option<Judgment> {
    let text = command.replace('\\', "/").replace(['\'', '"'], "");
    (text.contains(GRANT_DIR_NAME) || GRANT_MARKER.is_match(&text)).then(|| {
        grant_forgery_judgment(format!("셸 명령에 허용 표시(`git 허용:`) 또는 허용 기록 폴더(`{GRANT_DIR_NAME}`)가 있음"))
    })
}

/// 도구 입력 값의 모든 글(객체는 키와 값, 목록은 항목, 차례대로).
pub fn tool_input_strings(value: &JValue) -> Vec<String> {
    let mut out = Vec::new();
    collect_strings(value, &mut out);
    out
}

fn collect_strings(value: &JValue, out: &mut Vec<String>) {
    match value {
        JValue::Str(text) => out.push(text.clone()),
        JValue::Obj(pairs) => {
            for (key, item) in pairs {
                out.push(key.clone());
                collect_strings(item, out);
            }
        }
        JValue::Arr(items) => items.iter().for_each(|item| collect_strings(item, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').filter(|word| !word.is_empty()).map(str::to_string).collect()
    }

    fn judged(text: &str) -> Option<(Instead, bool)> {
        let argv = words(text);
        hand_git(&argv[0], &argv[1..]).map(|found| (found.instead, found.lost))
    }

    #[test]
    fn hand_git_follows_the_table() {
        for passes in [
            "add -n a.txt", "stage --dry-run", "commit --dry-run", "checkout", "rm -n a", "mv --dry-run a b", "clean -n", "clean -nfd", "stash list", "stash show -p", "apply --check x.patch",
            "apply --stat x", "am --show-current-patch", "rebase --show-current-patch", "push -n", "push --dry-run origin main", "tag", "tag -l v*", "tag -n", "tag -v v1",
            "tag --contains HEAD", "tag --points-at HEAD", "branch", "branch -a", "branch -vv", "branch --list x", "branch --show-current", "branch -u origin/x", "branch --unset-upstream",
            "branch --contains HEAD", "branch --merged main", "worktree", "worktree list", "worktree lock x", "worktree unlock x", "worktree repair", "worktree prune -n", "sparse-checkout",
            "sparse-checkout list", "submodule", "submodule status", "submodule summary", "submodule foreach git status", "submodule -h update", "symbolic-ref HEAD", "status", "log", "diff",
            "show HEAD", "fetch", "fetch origin main:main", "fetch -f", "fetch --prune origin", "fetch -f origin main", "fetch origin +refs/heads/*:refs/remotes/origin/*",
            "fetch --dry-run origin +main:main", "reflog show", "reflog expire --dry-run --all", "gc", "gc --auto", "gc --no-prune", "gc --prune=never", "zap", "config user.name x", "remote add x y", "reflog", "clone x", "init", "update-index --chmod=+x a", "bisect start", "ls-remote", "nuke",
            "commit -h", "reset --help", "push -h", "merge --help",
        ] {
            assert_eq!(judged(passes), None, "{passes}");
        }
        use Instead::*;
        for (text, instead, lost) in [
            ("add .", Submit, false),
            ("stage a", Submit, false),
            ("commit -m x", Submit, false),
            ("commit -n -m x", Submit, false),
            ("commit -m --dry-run", Submit, false),
            ("reset", Submit, false),
            ("reset --soft HEAD~1", Submit, false),
            ("reset --hard", Undo, true),
            ("reset --har", Undo, true),
            ("reset --keep HEAD~1", Undo, true),
            ("restore a", Undo, true),
            ("restore --staged a", Submit, false),
            ("restore -SW a", Undo, true),
            ("checkout main", Switch, true),
            ("checkout .", Switch, true),
            ("checkout --detach main", Switch, false),
            ("checkout -", Switch, false),
            ("checkout -- a", Undo, true),
            ("checkout HEAD a", Undo, true),
            ("checkout --ours a", Undo, true),
            ("checkout -f main", Undo, true),
            ("checkout -b x", Branch, false),
            ("checkout -B x", Branch, true),
            ("switch main", Switch, false),
            ("switch -c x", Branch, false),
            ("switch -C x", Branch, true),
            ("switch --discard-changes main", Undo, true),
            ("rm a", Remove, false),
            ("rm -rf a", Remove, true),
            ("mv a b", Move, false),
            ("mv -f a b", Move, true),
            ("clean -fd", Remove, true),
            ("clean -e -n", Remove, true),
            ("stash", Submit, false),
            ("stash pop", Submit, false),
            ("stash drop", Submit, true),
            ("apply x", Submit, false),
            ("apply --check --apply x", Submit, false),
            ("cherry-pick x", Submit, false),
            ("cherry-pick --abort", Submit, true),
            ("revert x", Submit, false),
            ("am --quit", Submit, true),
            ("merge x", Merge, false),
            ("merge --continue", GoOn, false),
            ("merge --abort", CallOff, true),
            ("pull", Receive, false),
            ("rebase main", Rebase, false),
            ("rebase --continue", GoOn, false),
            ("rebase --abort", CallOff, false),
            ("push", Push, false),
            ("push -o -n x", Push, false),
            ("push origin +main", Push, true),
            ("push origin :x", Push, true),
            ("push --force-with-lease", Push, true),
            ("push --delete origin x", Push, true),
            ("push --tags", Tag, false),
            ("push origin refs/tags/v1", Tag, false),
            ("push origin :refs/tags/v1", Tag, true),
            ("tag v1", Tag, false),
            ("tag -a v1 -m x", Tag, false),
            ("tag -d v1", Tag, true),
            ("tag -f v1", Tag, true),
            ("branch x", Branch, false),
            ("branch -v x", Branch, false),
            ("branch -f x", Branch, true),
            ("branch -D x", REMOVE_BRANCH, true),
            ("branch --del x", REMOVE_BRANCH, true),
            ("branch -m a b", REMOVE_BRANCH, true),
            ("worktree add ../x", AddFolder, false),
            ("worktree remove x", RemoveFolder, true),
            ("worktree move a b", MOVE_FOLDER, true),
            ("worktree prune", PruneFolders, true),
            ("sparse-checkout set x", Folders, false),
            ("submodule update", Inner, false),
            ("submodule add x", CHANGE_INNER, false),
            ("submodule deinit x", CHANGE_INNER, true),
            ("update-ref refs/tags/x HEAD", MOVE_REF, true),
            ("update-ref --stdin", MOVE_REF, true),
            ("symbolic-ref HEAD refs/heads/x", MOVE_REF, true),
            ("filter-branch -f --tree-filter x HEAD", REWRITE, true),
            ("reflog expire --expire=now --all", REWRITE, true),
            ("gc --prune=now", REWRITE, true),
            ("gc --aggressive --prune=all", REWRITE, true),
            ("fetch origin +main:main", REWRITE, true),
            ("fetch -f origin main:main", REWRITE, true),
            ("fetch --force origin refs/heads/main:refs/heads/main", REWRITE, true),
            ("read-tree HEAD", Submit, false),
            ("read-tree --reset HEAD", Submit, true),
            ("checkout-index -a", Submit, false),
            ("checkout-index -f -a", Submit, true),
        ] {
            assert_eq!(judged(text), Some((instead, lost)), "{text}");
        }
    }

    #[test]
    fn arguments_and_stop_text() {
        let parsed = git_arguments(&words("-fdx --a=b - x -ub -u c -- p"), "u", &[], None);
        let option = |name: &str, value: Option<&str>| (name.to_string(), value.map(str::to_string));
        assert_eq!(parsed.options, [option("-f", None), option("-d", None), option("-x", None), option("--a", Some("b")), option("-u", Some("b")), option("-u", Some("c"))]);
        assert_eq!((parsed.operands, parsed.paths), (words("- x"), Some(words("p"))));
        let stopped = git_arguments(&words("--path v foreach a --help"), "", &["--path"], Some(1));
        assert_eq!((stopped.options, stopped.operands), (vec![option("--path", Some("v"))], words("foreach a --help")));
        // 줄임: `--har` 는 `--hard`, 짧은 옵션은 정확히 같을 때만.
        assert!(option_given(&git_arguments(&words("--har"), "", &[], None), &["--hard"]));
        assert!(!option_given(&git_arguments(&words("--hardx"), "", &[], None), &["--hard"]));

        // 멈춤 글: 겹친 경우는 한 번.
        let stop = guard_stop_reason(&[GuardCase::AskUser, GuardCase::SlotRemove, GuardCase::AskUser], "rm -rf .repos", &["메모".to_string()]);
        let action = |case: GuardCase| case.action_line().unwrap();
        assert_eq!(stop, format!("{GUARD_STOP_LINE}\n{ASK_USER_LINE}\n{}\n메모\n거부한 호출: rm -rf .repos", action(GuardCase::SlotRemove)));
        assert_eq!(GuardCase::SlotNotOwned.for_thread(false), GuardCase::DelegatedTask);
        assert_eq!(GuardCase::SlotNoTask.for_thread(true), GuardCase::SlotNoTask);
        assert_eq!(GuardCase::AskUser.for_thread(false), GuardCase::AskUser);
    }

    #[test]
    fn grant_lines_and_forgery() {
        let marker = "허용";
        assert_eq!(grant_forgery_in_command("git commit -m \"x\""), None);
        let forged = grant_forgery_in_command(&format!("rm -rf .project_manager/.local/{GRANT_DIR_NAME}")).unwrap();
        assert_eq!((forged.verdict, forged.case), (Verdict::Deny, Some(GuardCase::GrantForgery)));
        assert_eq!(forged.reason, format!("셸 명령에 허용 표시(`git {marker}:`) 또는 허용 기록 폴더(`{GRANT_DIR_NAME}`)가 있음"));
        assert!(grant_forgery_in_command(&format!("echo 'git  {marker} : x'")).is_some());
        assert!(grant_forgery_in_command(&format!("a\\{GRANT_DIR_NAME}")).is_some());
        assert!(grant_forgery_in_command(&format!("a\\{}\"{}", &GRANT_DIR_NAME[..3], &GRANT_DIR_NAME[3..])).is_some(), "따옴표로 쪼개도 찾는다");
        let text = format!("x\n  git  {marker} :  git reset --hard  \t\nno git {marker}:y\ngit\t{marker}:\n");
        assert_eq!(grant_lines(&text), ["git reset --hard", ""]);
        assert!(has_grant_line(&text) && !has_grant_line(&format!("no git {marker}: y")));
        let input = pm_pycompat::pyjson::loads(r#"{"a": ["b", {"c": 1, "d": null}], "e": "f"}"#).unwrap();
        assert_eq!(tool_input_strings(&input), ["a", "b", "c", "d", "e", "f"]);
    }
}
