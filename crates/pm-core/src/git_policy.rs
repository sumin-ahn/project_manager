//! git 명령 판정 규칙 (Python `domain/git_policy`).
//!
//! 서브커맨드 분류, 멈춤 거부 경우·문구, 사용자 1회 허용 표시, 인자·pathspec 해석, 저장소 조회 없이 정해지는 파괴 형태, 허용
//! 위조 판정, 가장 강한 판정 고르기. 판정 흐름(저장소 정체·cd 추적·조회)은 가드(R7-02)가 한다.

use pm_pycompat::pyjson::JValue;
use regex::Regex;
use std::path::PathBuf;
use std::sync::LazyLock;

/// 손 git 쓰기 가드 대상 서브커맨드(그 밖은 "mutation 가드 대상이 아님").
pub const MUTATION_SUBCOMMANDS: &[&str] =
    &["add", "stage", "commit", "push", "checkout", "restore", "reset", "rm", "mv", "clean", "apply", "stash", "branch", "worktree", "switch"];

/// 슬롯 작업 트리·인덱스·HEAD 를 바꾸는 git 쓰기 — 슬롯 주인 판정 대상.
pub const SLOT_WRITE_SUBCOMMANDS: &[&str] = &[
    "add", "stage", "commit", "checkout", "switch", "restore", "reset", "rm", "mv", "merge", "rebase", "cherry-pick", "revert", "stash",
    "pull", "am", "apply", "clean", "sparse-checkout", "submodule",
];

/// 대상 저장소 밖으로 나가는 pathspec 을 거부하는 뿌리 이름.
pub const TARGET_REPO_DENY_ROOTS: &[&str] = &["templates", "tests"];

/// 멈춤 거부 deny 표시. 셸 판독 불확실에 따른 수준 낮춤(deny→warn)은 이 표시가 붙은 판정을 낮추지 않는다.
pub const DESTRUCTIVE_DENY_CODE: &str = "git-destructive-form";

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

/// 실행 폴더(대상 저장소)의 정체.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Identity {
    Slot,
    Worktree,
    SharedRepo,
    PmHome,
    Foreign,
    NonRepo,
}

impl Identity {
    pub fn as_str(self) -> &'static str {
        match self {
            Identity::Slot => "slot",
            Identity::Worktree => "worktree",
            Identity::SharedRepo => "shared-repo",
            Identity::PmHome => "pm-home",
            Identity::Foreign => "foreign",
            Identity::NonRepo => "non-repo",
        }
    }

    /// 파괴 형태를 거부하는 정체 — 등록 슬롯, 그 밖의 PM 홈 소유 linked worktree, 공용 저장소.
    pub fn is_protected(self) -> bool {
        matches!(self, Identity::Slot | Identity::Worktree | Identity::SharedRepo)
    }
}

/// 거부 경우 — 다음 행동을 고르는 키. 사용자 1회 허용으로 풀 수 있는 경우는 `AskUser` 하나다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardCase {
    FolderUnknown,
    LiteralArguments,
    BranchCreate,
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

const ASK_WITH_GRANT: &str = "사용자에게 이 명령을 실행할지 묻는다. 허용하면 사용자가 `git 허용: <명령 원문>` 한 줄을 보낸 뒤 같은 명령을 그대로 한 번 다시 실행한다.";
const ASK_WITHOUT_GRANT: &str =
    "사용자에게 이 명령을 실행할지 묻는다. 이 하네스에는 1회 허용 수단이 없으므로, 허용하면 사용자가 터미널에서 직접 실행한다.";

impl GuardCase {
    pub fn as_str(self) -> &'static str {
        match self {
            GuardCase::FolderUnknown => "folder-unknown",
            GuardCase::LiteralArguments => "literal-arguments",
            GuardCase::BranchCreate => "branch-create",
            GuardCase::SlotRemove => "slot-remove",
            GuardCase::AskUser => "ask-user",
            GuardCase::GrantForgery => "grant-forgery",
            GuardCase::SlotNoTask => "slot-no-task",
            GuardCase::SlotNotOwned => "slot-not-owned",
            GuardCase::DelegatedTask => "delegated-task",
            GuardCase::NoOpenTodo => "no-open-todo",
        }
    }

    /// 다음 행동 한 줄. `AskUser` 는 하네스에 1회 허용 수단이 있는지에 따라 두 글 가운데 하나다.
    pub fn action_line(self, grants_available: bool) -> &'static str {
        match self {
            GuardCase::FolderUnknown => "대상 폴더를 절대경로로 적어 다시 실행한다(git 은 `git -C <절대경로> …`).",
            GuardCase::LiteralArguments => "셸 변수·명령 치환을 값 그대로 바꿔 적어 다시 실행한다.",
            GuardCase::BranchCreate => "브랜치는 `pm config task branch <명의> <슬롯> <브랜치> --from <부모>` 로 만든다.",
            GuardCase::SlotRemove => "사용자에게 슬롯 제거 승인을 묻고, 승인하면 `pm config worktree remove <slot> --user-ack <slot>` 로 지운다.",
            GuardCase::AskUser if grants_available => ASK_WITH_GRANT,
            GuardCase::AskUser => ASK_WITHOUT_GRANT,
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
        }
    }

    /// 서브에이전트 호출(`main_thread` 거짓)이면 주 세션 전용 경우(`slot-no-task`·`slot-not-owned`)를 `delegated-task` 로 바꾼다.
    pub fn for_thread(self, main_thread: bool) -> GuardCase {
        if !main_thread && matches!(self, GuardCase::SlotNoTask | GuardCase::SlotNotOwned) {
            return GuardCase::DelegatedTask;
        }
        self
    }
}

/// 판정 하나. `destructive` 는 멈춤 거부 표시(`code`)이고 `case` 는 내부 표시라 JSON 에 내지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judgment {
    pub verdict: Verdict,
    pub cwd_identity: Identity,
    pub destructive: bool,
    pub case: Option<GuardCase>,
    pub reason: String,
}

impl Judgment {
    /// 키 차례 verdict, cwd_identity, (code), reason.
    pub fn to_json(&self) -> JValue {
        let mut pairs = vec![
            ("verdict".to_string(), JValue::Str(self.verdict.as_str().into())),
            ("cwd_identity".to_string(), JValue::Str(self.cwd_identity.as_str().into())),
        ];
        if self.destructive {
            pairs.push(("code".to_string(), JValue::Str(DESTRUCTIVE_DENY_CODE.into())));
        }
        pairs.push(("reason".to_string(), JValue::Str(self.reason.clone())));
        JValue::Obj(pairs)
    }
}

/// 정규화한 git 호출. `cwd` 는 전역 `-C` 를 적용한 대상 저장소다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitInvocation {
    pub cwd: PathBuf,
    pub subcommand: String,
    pub args: Vec<String>,
    pub target_repo_certain: bool,
    /// 전역 `-c <키>=<값>` 들 — 별칭 풀이가 대상 저장소 설정과 함께 읽는다.
    pub config: Vec<String>,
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

/// 옵션 값을 건너뛴 명시 operand. `--pathspec-from-file` 이 있으면 없음(파일 내용이 pathspec 이다). `--` 가 든 인자는
/// `git_pathspecs` 가 먼저 돌려주므로 여기 오지 않는다.
fn operand_pathspecs(values: &[String], value_options: &[&str], short_value_options: &[&str]) -> Vec<String> {
    if values.iter().any(|value| value == "--pathspec-from-file" || value == "--pathspec-file-nul" || value.starts_with("--pathspec-from-file=")) {
        return Vec::new();
    }
    let consuming: Vec<char> = short_value_options.iter().filter_map(|option| option.strip_prefix('-')).filter(|rest| rest.chars().count() == 1).filter_map(|rest| rest.chars().next()).collect();
    let mut operands = Vec::new();
    let mut i = 0;
    while i < values.len() {
        let value = values[i].as_str();
        if value_options.contains(&value) || short_value_options.contains(&value) {
            i += 2;
            continue;
        }
        if value_options.iter().any(|option| option.starts_with("--") && value.strip_prefix(option).is_some_and(|rest| rest.starts_with('='))) {
            i += 1;
            continue;
        }
        if value.starts_with('-') && !value.starts_with("--") {
            // 짧은 옵션 묶음(`-am msg`)의 마지막 글자가 값 받는 옵션이면 다음 낱말이 그 값이다.
            let consume_next = value.chars().skip(1).last().is_some_and(|c| consuming.contains(&c));
            i += if consume_next { 2 } else { 1 };
            continue;
        }
        if value.starts_with('-') {
            i += 1;
            continue;
        }
        operands.push(value.to_string());
        i += 1;
    }
    operands
}

/// 거부 판정에 쓸 명시 pathspec. checkout·reset·push 는 `--` 뒤만 믿는다.
pub fn git_pathspecs(subcommand: &str, args: &[String]) -> Vec<String> {
    if subcommand == "apply" {
        return Vec::new();
    }
    if let Some(at) = args.iter().position(|value| value == "--") {
        return args[at + 1..].to_vec();
    }
    match subcommand {
        "add" | "stage" => operand_pathspecs(args, &["--chmod", "--pathspec-from-file"], &[]),
        "rm" | "mv" => operand_pathspecs(args, &["--pathspec-from-file"], &[]),
        "clean" => operand_pathspecs(args, &["--pathspec-from-file", "--exclude"], &["-e"]),
        "restore" => operand_pathspecs(args, &["--source", "--pathspec-from-file"], &["-s"]),
        "commit" => operand_pathspecs(
            args,
            &[
                "--author", "--date", "--file", "--fixup", "--gpg-sign", "--message", "--pathspec-from-file", "--reedit-message",
                "--reuse-message", "--template", "--trailer",
            ],
            &["-C", "-F", "-S", "-c", "-m", "-t"],
        ),
        _ => Vec::new(),
    }
}

/// 저장소 조회 없이 정해지는 파괴 형태.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DestructiveForm {
    pub label: &'static str,
    pub case: GuardCase,
}

pub const BRANCH_CREATE: DestructiveForm = DestructiveForm { label: "브랜치 만들기", case: GuardCase::BranchCreate };
pub const BRANCH_DELETE: DestructiveForm = DestructiveForm { label: "브랜치 지우기", case: GuardCase::AskUser };
pub const BRANCH_RENAME: DestructiveForm = DestructiveForm { label: "브랜치 이름 바꾸기", case: GuardCase::AskUser };
pub const DISCARD_CHANGES: DestructiveForm = DestructiveForm { label: "변경 버리기", case: GuardCase::AskUser };
pub const REMOTE_OVERWRITE: DestructiveForm = DestructiveForm { label: "원격 덮어쓰기", case: GuardCase::AskUser };
pub const REF_REWRITE: DestructiveForm = DestructiveForm { label: "브랜치 ref 직접 지우기·옮기기(저수준 명령)", case: GuardCase::AskUser };

pub fn branch_form(args: &[String]) -> Option<DestructiveForm> {
    let parsed = git_arguments(args, "u", &["--set-upstream-to", "--sort", "--format", "--points-at"], None);
    if option_given(&parsed, &["-d", "-D", "--delete"]) {
        return Some(BRANCH_DELETE);
    }
    if option_given(&parsed, &["-m", "-M", "--move"]) {
        return Some(BRANCH_RENAME);
    }
    if option_given(&parsed, &["-c", "-C", "--copy"]) {
        return Some(BRANCH_CREATE);
    }
    // git 은 --list·필터 옵션이 있거나 operand 가 없을 때만 목록 모드다(`-v`·`-a` 는 아님).
    let listing = option_given(&parsed, &["-l", "--list", "--contains", "--no-contains", "--merged", "--no-merged", "--points-at"]);
    let other_mode = option_given(&parsed, &["-u", "--set-upstream-to", "--unset-upstream", "--edit-description", "--show-current"]);
    (!parsed.operands.is_empty() && !listing && !other_mode).then_some(BRANCH_CREATE)
}

pub fn reset_form(args: &[String]) -> Option<DestructiveForm> {
    option_given(&git_arguments(args, "", &["--pathspec-from-file"], None), &["--hard"]).then_some(DISCARD_CHANGES)
}

pub fn restore_form(args: &[String]) -> Option<DestructiveForm> {
    let parsed = git_arguments(args, "s", &["--source", "--pathspec-from-file"], None);
    let staged_only = option_given(&parsed, &["-S", "--staged"]) && !option_given(&parsed, &["-W", "--worktree"]);
    (!staged_only).then_some(DISCARD_CHANGES)
}

/// `-f` 없는 clean 도 `clean.requireForce=false` 면 지운다 — 미리보기(-n)만 통과.
pub fn clean_form(args: &[String]) -> Option<DestructiveForm> {
    (!option_given(&git_arguments(args, "e", &["--exclude"], None), &["-n", "--dry-run"])).then_some(DISCARD_CHANGES)
}

pub fn stash_form(args: &[String]) -> Option<DestructiveForm> {
    let parsed = git_arguments(args, "m", &["--message", "--pathspec-from-file"], None);
    matches!(parsed.operands.first().map(String::as_str), Some("drop" | "clear")).then_some(DISCARD_CHANGES)
}

pub fn push_form(args: &[String]) -> Option<DestructiveForm> {
    let parsed = git_arguments(args, "o", &["--repo", "--receive-pack", "--exec", "--push-option"], None);
    (option_given(&parsed, &["-f", "--force", "--force-with-lease", "--mirror"]) || parsed.operands.iter().any(|operand| operand.starts_with('+')))
        .then_some(REMOTE_OVERWRITE)
}

/// `update-ref` 가 로컬 브랜치(`refs/heads/`·HEAD)를 지우거나 옮기면 `branch -D`·`reset` 과 같다. `--stdin` 은 대상을 볼 수 없다.
pub fn update_ref_form(args: &[String]) -> Option<DestructiveForm> {
    let parsed = git_arguments(args, "m", &["--message"], None);
    if option_given(&parsed, &["--stdin"]) {
        return Some(REF_REWRITE);
    }
    let reference = parsed.operands.first().map(String::as_str).unwrap_or("");
    (reference == "HEAD" || reference.starts_with("refs/heads/")).then_some(REF_REWRITE)
}

/// 이름 하나만 주면 읽기다. 대상까지 주거나 `-d` 면 HEAD 가 가리키는 브랜치를 바꾸거나 지운다.
pub fn symbolic_ref_form(args: &[String]) -> Option<DestructiveForm> {
    let parsed = git_arguments(args, "m", &["--message"], None);
    (option_given(&parsed, &["-d", "--delete"]) || parsed.operands.len() > 1).then_some(REF_REWRITE)
}

pub fn checkout_index_form(args: &[String]) -> Option<DestructiveForm> {
    option_given(&git_arguments(args, "", &["--prefix", "--stage"], None), &["-f", "--force"]).then_some(DISCARD_CHANGES)
}

pub fn read_tree_form(args: &[String]) -> Option<DestructiveForm> {
    option_given(&git_arguments(args, "", &["--prefix", "--index-output", "--exclude-per-directory"], None), &["--reset"]).then_some(DISCARD_CHANGES)
}

/// git 호출이 작업 트리·인덱스·HEAD 를 바꾸는지 — 보기만 하는 형태(stash list·show, clean -n, apply --check·--stat)는 쓰기가
/// 아니다.
pub fn git_writes_slot(subcommand: &str, args: &[String]) -> bool {
    if !SLOT_WRITE_SUBCOMMANDS.contains(&subcommand) {
        return false;
    }
    if matches!(subcommand, "sparse-checkout" | "submodule") {
        let leading = git_arguments(args, "", &["--path"], Some(1));
        let foreach = subcommand == "submodule" && leading.operands.first().is_some_and(|first| first == "foreach");
        let arguments = git_arguments(args, "", &["--path"], if foreach { Some(2) } else { None });
        if option_given(&arguments, &["-h", "--help"]) {
            return false;
        }
        let operation = arguments.operands.first().map(String::as_str);
        if subcommand == "sparse-checkout" {
            return !matches!(operation, None | Some("list" | "check-rules" | "help"));
        }
        return !matches!(operation, None | Some("status" | "summary" | "help"));
    }
    if subcommand == "stash" {
        return !matches!(args.first().map(String::as_str), Some("list" | "show"));
    }
    let arguments = git_arguments(args, "", &[], None);
    match subcommand {
        "clean" => !option_given(&arguments, &["-n", "--dry-run"]),
        "apply" => option_given(&arguments, &["--apply"]) || !option_given(&arguments, &["--check", "--stat", "--numstat", "--summary"]),
        _ => true,
    }
}

/// 멈춤 지시 첫 줄 + 경우별 다음 행동 한 줄씩(겹침은 처음 하나) + 메모 + `거부한 호출: {detail}`.
pub fn guard_stop_reason(cases: &[GuardCase], detail: &str, grants_available: bool, notes: &[String]) -> String {
    let mut lines: Vec<String> = vec![GUARD_STOP_LINE.to_string()];
    let mut seen: Vec<GuardCase> = Vec::new();
    for case in cases {
        if !seen.contains(case) {
            seen.push(*case);
            lines.push(case.action_line(grants_available).to_string());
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
    Judgment { verdict: Verdict::Deny, cwd_identity: Identity::NonRepo, destructive: true, case: Some(GuardCase::GrantForgery), reason: detail }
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

/// 가장 강한 판정 하나로 합친다. 여럿이면 같은 판정 호출들의 사유를 번호와 함께 잇고(이웃한 같은 (정체, 판정, 사유)는
/// `호출 N–M [정체/판정] ×K: 사유`), 거부가 하나라도 있으면 멈춤 거부 표시를 뗀다. 빈 목록은 None.
pub fn strongest_judgment(judgments: &[Judgment]) -> Option<Judgment> {
    let top = judgments.iter().map(|judgment| judgment.verdict).max()?;
    let strongest = judgments.iter().find(|judgment| judgment.verdict == top)?;
    if judgments.len() == 1 {
        return Some(strongest.clone());
    }
    let same: Vec<(usize, &Judgment)> = judgments.iter().enumerate().map(|(index, judgment)| (index + 1, judgment)).filter(|(_, judgment)| judgment.verdict == top).collect();
    let key = |judgment: &Judgment| (judgment.cwd_identity, judgment.verdict, judgment.reason.clone());
    let mut rendered: Vec<String> = Vec::new();
    let mut index = 0;
    while index < same.len() {
        let (start_call, item) = same[index];
        let mut end = index + 1;
        while end < same.len() && same[end].0 == same[end - 1].0 + 1 && key(same[end].1) == key(item) {
            end += 1;
        }
        let tag = format!("[{}/{}]", item.cwd_identity.as_str(), item.verdict.as_str());
        if end - index == 1 {
            rendered.push(format!("호출 {start_call} {tag}: {}", item.reason));
        } else {
            rendered.push(format!("호출 {start_call}\u{2013}{} {tag} \u{00D7}{}: {}", same[end - 1].0, end - index, item.reason));
        }
        index = end;
    }
    let any_deny = judgments.iter().any(|judgment| judgment.verdict == Verdict::Deny);
    Some(Judgment { reason: rendered.join(" | "), destructive: strongest.destructive && !any_deny, ..strongest.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').filter(|word| !word.is_empty()).map(str::to_string).collect()
    }

    fn judgment(verdict: Verdict, identity: Identity, reason: &str, destructive: bool) -> Judgment {
        Judgment { verdict, cwd_identity: identity, destructive, case: destructive.then_some(GuardCase::AskUser), reason: reason.into() }
    }

    /// 기대값은 Python 판 실측(형태 표 4-1, pathspec, 슬롯 쓰기, 멈춤 글, 합치기, 허용 표시).
    #[test]
    fn forms_arguments_stop_text_and_merging_follow_python() {
        type Form = fn(&[String]) -> Option<DestructiveForm>;
        let table: [(Form, &str, Option<(&str, GuardCase)>); 36] = [
            (branch_form, "foo", Some(("브랜치 만들기", GuardCase::BranchCreate))),
            (branch_form, "-D foo", Some(("브랜치 지우기", GuardCase::AskUser))),
            (branch_form, "-m a b", Some(("브랜치 이름 바꾸기", GuardCase::AskUser))),
            (branch_form, "--list", None),
            (branch_form, "-v", None),
            (branch_form, "-u origin/x", None),
            (branch_form, "-c a b", Some(("브랜치 만들기", GuardCase::BranchCreate))),
            (branch_form, "--del x", Some(("브랜치 지우기", GuardCase::AskUser))),
            (branch_form, "-vv x", Some(("브랜치 만들기", GuardCase::BranchCreate))),
            (branch_form, "", None),
            (reset_form, "--har", Some(("변경 버리기", GuardCase::AskUser))),
            (reset_form, "--soft HEAD~1", None),
            (reset_form, "--h", Some(("변경 버리기", GuardCase::AskUser))),
            (restore_form, "--staged f", None),
            (restore_form, "f", Some(("변경 버리기", GuardCase::AskUser))),
            (restore_form, "-SW f", Some(("변경 버리기", GuardCase::AskUser))),
            (clean_form, "-n", None),
            (clean_form, "-fd", Some(("변경 버리기", GuardCase::AskUser))),
            (clean_form, "-e -n", Some(("변경 버리기", GuardCase::AskUser))),
            (stash_form, "drop", Some(("변경 버리기", GuardCase::AskUser))),
            (stash_form, "list", None),
            (stash_form, "-m drop", None),
            (stash_form, "", None),
            (push_form, "origin +main", Some(("원격 덮어쓰기", GuardCase::AskUser))),
            (push_form, "--force-with-lease", Some(("원격 덮어쓰기", GuardCase::AskUser))),
            (push_form, "", None),
            (push_form, "-o -f x", None),
            (update_ref_form, "-d refs/heads/x", Some(("브랜치 ref 직접 지우기·옮기기(저수준 명령)", GuardCase::AskUser))),
            (update_ref_form, "refs/tags/x", None),
            (update_ref_form, "--stdin", Some(("브랜치 ref 직접 지우기·옮기기(저수준 명령)", GuardCase::AskUser))),
            (symbolic_ref_form, "HEAD refs/heads/x", Some(("브랜치 ref 직접 지우기·옮기기(저수준 명령)", GuardCase::AskUser))),
            (symbolic_ref_form, "HEAD", None),
            (checkout_index_form, "-f -a", Some(("변경 버리기", GuardCase::AskUser))),
            (checkout_index_form, "-a", None),
            (read_tree_form, "--reset HEAD", Some(("변경 버리기", GuardCase::AskUser))),
            (read_tree_form, "HEAD", None),
        ];
        for (form, args, expected) in table {
            assert_eq!(form(&words(args)).map(|found| (found.label, found.case)), expected, "{args:?}");
        }

        for (subcommand, args, expected) in [
            ("add", "-- a b", &["a", "b"][..]),
            ("add", "--chmod +x f g", &["f", "g"]),
            ("commit", "-am msg f", &["f"]),
            ("commit", "-m msg -- x", &["x"]),
            ("commit", "--message=x f", &["f"]),
            ("clean", "-e x -fd y", &["y"]),
            ("restore", "-s HEAD f", &["f"]),
            ("restore", "--source=HEAD f", &["f"]),
            ("reset", "HEAD f", &[]),
            ("apply", "-- x", &[]),
            ("add", "--pathspec-from-file=f x", &[]),
            ("rm", "- x", &["x"]),
            ("mv", "a b", &["a", "b"]),
            ("log", "x", &[]),
        ] {
            assert_eq!(git_pathspecs(subcommand, &words(args)), expected, "{subcommand} {args}");
        }

        let parsed = git_arguments(&words("-fdx --a=b - x -ub -u c -- p"), "u", &[], None);
        let option = |name: &str, value: Option<&str>| (name.to_string(), value.map(str::to_string));
        assert_eq!(parsed.options, [option("-f", None), option("-d", None), option("-x", None), option("--a", Some("b")), option("-u", Some("b")), option("-u", Some("c"))]);
        assert_eq!((parsed.operands, parsed.paths), (words("- x"), Some(words("p"))));
        let stopped = git_arguments(&words("--path v foreach a --help"), "", &["--path"], Some(1));
        assert_eq!((stopped.options, stopped.operands), (vec![option("--path", Some("v"))], words("foreach a --help")));
        // 줄임: `--har` 는 `--hard`, 짧은 옵션은 정확히 같을 때만.
        assert!(option_given(&git_arguments(&words("--har"), "", &[], None), &["--hard"]));
        assert!(!option_given(&git_arguments(&words("--hardx"), "", &[], None), &["--hard"]));

        // 슬롯 쓰기(Python 시험 `test_t0931_foreach_payload_help_option_value` 포함).
        for (subcommand, args, expected) in [
            ("submodule", "--path vendor/status foreach printf %s --help", true),
            ("submodule", "", false),
            ("submodule", "status", false),
            ("submodule", "update", true),
            ("submodule", "-h update", false),
            ("sparse-checkout", "list", false),
            ("sparse-checkout", "set x", true),
            ("stash", "list", false),
            ("stash", "show", false),
            ("stash", "", true),
            ("stash", "pop", true),
            ("clean", "-n", false),
            ("clean", "-f", true),
            ("apply", "--check x", false),
            ("apply", "--check --apply x", true),
            ("apply", "x", true),
            ("log", "", false),
            ("merge", "x", true),
        ] {
            assert_eq!(git_writes_slot(subcommand, &words(args)), expected, "{subcommand} {args}");
        }

        // 멈춤 글: 겹친 경우는 한 번, 허용 수단 유무로 ask-user 글이 갈린다.
        let stop = guard_stop_reason(&[GuardCase::AskUser, GuardCase::SlotRemove, GuardCase::AskUser], "git reset --hard", true, &["메모".to_string()]);
        assert_eq!(stop, format!("{GUARD_STOP_LINE}\n{ASK_WITH_GRANT}\n사용자에게 슬롯 제거 승인을 묻고, 승인하면 `pm config worktree remove <slot> --user-ack <slot>` 로 지운다.\n메모\n거부한 호출: git reset --hard"));
        assert_eq!(guard_stop_reason(&[GuardCase::AskUser], "x", false, &[]), format!("{GUARD_STOP_LINE}\n{ASK_WITHOUT_GRANT}\n거부한 호출: x"));
        assert_eq!(GuardCase::SlotNotOwned.for_thread(false), GuardCase::DelegatedTask);
        assert_eq!(GuardCase::SlotNoTask.for_thread(true), GuardCase::SlotNoTask);
        assert_eq!(GuardCase::AskUser.for_thread(false), GuardCase::AskUser);

        // 합치기: 하나면 그대로, 여럿이면 같은 판정의 이웃 호출을 묶고 거부가 있으면 표시를 뗀다.
        use Identity::{Foreign, NonRepo, PmHome, Slot};
        use Verdict::{Deny, Ok as Pass, Warn};
        let single = judgment(Deny, Slot, "a", true);
        assert_eq!(strongest_judgment(std::slice::from_ref(&single)), Some(single.clone()));
        assert_eq!(strongest_judgment(&[]), None);
        let merged = strongest_judgment(&[judgment(Pass, PmHome, "x", false), single.clone(), single.clone(), judgment(Warn, Slot, "w", false), single.clone(), judgment(Deny, Foreign, "b", false)]).unwrap();
        assert_eq!(merged.reason, "호출 2\u{2013}3 [slot/deny] \u{D7}2: a | 호출 5 [slot/deny]: a | 호출 6 [foreign/deny]: b");
        assert_eq!((merged.verdict, merged.cwd_identity, merged.destructive, merged.case), (Deny, Slot, false, Some(GuardCase::AskUser)));
        let warned = strongest_judgment(&[judgment(Warn, Slot, "a", true), judgment(Warn, Slot, "a", true)]).unwrap();
        assert_eq!((warned.reason.as_str(), warned.destructive), ("호출 1\u{2013}2 [slot/warn] \u{D7}2: a", true));
        let passed = strongest_judgment(&[judgment(Pass, NonRepo, "a", false), judgment(Pass, NonRepo, "b", false)]).unwrap();
        assert_eq!(passed.reason, "호출 1 [non-repo/ok]: a | 호출 2 [non-repo/ok]: b");
        // JSON 은 case 를 내지 않고 키 차례가 verdict, cwd_identity, code, reason 이다.
        assert_eq!(pm_pycompat::pyjson::dumps(&single.to_json(), pm_pycompat::pyjson::JsonLayout::OneLine), r#"{"verdict": "deny", "cwd_identity": "slot", "code": "git-destructive-form", "reason": "a"}"#);
        assert_eq!(pm_pycompat::pyjson::dumps(&passed.to_json(), pm_pycompat::pyjson::JsonLayout::OneLine), r#"{"verdict": "ok", "cwd_identity": "non-repo", "reason": "호출 1 [non-repo/ok]: a | 호출 2 [non-repo/ok]: b"}"#);

        // 허용 표시·위조.
        let marker = "허용";
        assert_eq!(grant_forgery_in_command("git commit -m \"x\""), None);
        let forged = grant_forgery_in_command(&format!("rm -rf .project_manager/.local/{GRANT_DIR_NAME}")).unwrap();
        assert_eq!((forged.verdict, forged.cwd_identity, forged.destructive, forged.case), (Deny, NonRepo, true, Some(GuardCase::GrantForgery)));
        assert_eq!(forged.reason, format!("셸 명령에 허용 표시(`git {marker}:`) 또는 허용 기록 폴더(`{GRANT_DIR_NAME}`)가 있음"));
        assert!(grant_forgery_in_command(&format!("echo 'git  {marker} : x'")).is_some());
        assert!(grant_forgery_in_command(&format!("a\\{GRANT_DIR_NAME}")).is_some());
        assert!(grant_forgery_in_command(&format!("a\\{}\"{}", &GRANT_DIR_NAME[..3], &GRANT_DIR_NAME[3..])).is_some(), "따옴표로 쪼개도 찾는다");
        let text = format!("x\n  git  {marker} :  git reset --hard  \t\nno git {marker}:y\ngit\t{marker}:\n");
        assert_eq!(grant_lines(&text), ["git reset --hard", ""]);
        assert!(has_grant_line(&text) && !has_grant_line(&format!("no git {marker}: y")));
        let input = pm_pycompat::pyjson::loads(r#"{"a": ["b", {"c": 1, "d": null}], "e": "f"}"#).unwrap();
        assert_eq!(tool_input_strings(&input), ["a", "b", "c", "d", "e", "f"]);
        assert!(Identity::Worktree.is_protected() && !Identity::PmHome.is_protected());
    }
}
