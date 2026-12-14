//! git 호출 하나의 판정 (Python `app/hooks.py` 의 `_git_invocation`·형태 판정·`_git_alias_resolved`·
//! `_indirect_git_destructive_argvs`, `app/engine_guard.py` 의 `judge_git_check`).

use super::{expand_user, Guard};
use crate::git::{alias_value, command_names, commit_exists, local_branch_exists, GitRunner};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::git_policy::{
    branch_form, checkout_index_form, clean_form, git_arguments, git_pathspecs, git_writes_slot, option_given, push_form, read_tree_form,
    reset_form, restore_form, stash_form, symbolic_ref_form, update_ref_form, DestructiveForm, GitInvocation, GuardCase, Identity, Judgment,
    Verdict, BRANCH_CREATE, DISCARD_CHANGES, MUTATION_SUBCOMMANDS,
};
use pm_core::platform::Os;
use pm_core::shell_command::command_name;
use pm_core::shell_policy::shlex_split;
use pm_pycompat::pyfmt::py_isspace;
use std::path::{Path, PathBuf};

const SLOT_REMOVE: DestructiveForm = DestructiveForm { label: "슬롯 지우기", case: GuardCase::SlotRemove };
const SLOT_MOVE: DestructiveForm = DestructiveForm { label: "슬롯 옮기기", case: GuardCase::AskUser };
const UNRESOLVED_ARGUMENTS: DestructiveForm =
    DestructiveForm { label: "셸 변수·명령 치환이 든 인자(형태를 정적으로 풀 수 없음)", case: GuardCase::LiteralArguments };
const UNRESOLVED_REF: DestructiveForm =
    DestructiveForm { label: "대상 저장소를 정할 수 없어 기존 브랜치·커밋 전환인지 확인할 수 없음", case: GuardCase::FolderUnknown };
const UNKNOWN_CHECKOUT_NAME: DestructiveForm = DestructiveForm {
    label: "기존 커밋이 아닌 이름 — 경로 복원(변경 버리기) 또는 원격 추적 브랜치로 브랜치 만들기",
    case: GuardCase::AskUser,
};
const UNKNOWN_LOCAL_BRANCH: DestructiveForm =
    DestructiveForm { label: "로컬 브랜치가 아닌 이름 — 원격 추적 브랜치로 브랜치 만들기", case: GuardCase::BranchCreate };

/// 전역 옵션 가운데 값 하나를 받는 것.
const VALUE_OPTIONS: &[&str] = &["-c", "--config-env", "--git-dir", "--work-tree", "--namespace"];
/// 대상 저장소를 바꾸는 전역 옵션과 환경 변수 앞붙임.
const TARGET_OPTIONS: &[&str] = &["--git-dir", "--work-tree"];
const TARGET_ENV_PREFIXES: &[&str] = &["GIT_WORK_TREE=", "GIT_DIR="];
/// 셸이 펼칠 글자(변수·명령 치환).
const EXPANSION_CHARS: [char; 2] = ['$', '`'];
const GIT_WORD: &str = "git";
/// 간접 글의 git 호출에서 인자 낱말이 될 수 없는 글자(Python `[^\s;&|()<>'",\[\]]`).
const INDIRECT_ARGUMENT_STOPS: &[char] = &[';', '&', '|', '(', ')', '<', '>', '\'', '"', ',', '[', ']'];

/// 전역 옵션을 걷은 git argv. `targets` 는 `-C` 값들(차례대로, 펼치기 전 글).
struct ParsedGit {
    targets: Vec<String>,
    subcommand: String,
    args: Vec<String>,
    target_repo_certain: bool,
    config: Vec<String>,
}

/// `_git_invocation` 의 글 몫 — 첫 git 낱말(D7: 이름 비교) 뒤 전역 옵션과 `-C` 를 걷어 서브커맨드를 찾는다. 모르는 전역
/// 옵션은 한 낱말 옵션으로 본다. 앞붙임 `GIT_DIR=`·`GIT_WORK_TREE=`, `--git-dir`·`--work-tree`, 셸 변수가 든 `-C` 는 대상을
/// 정적으로 정하지 못한다.
fn parse_git_argv(argv: &[String], os: Os) -> Option<ParsedGit> {
    let start = argv.iter().position(|token| command_name(token, os) == GIT_WORD)?;
    let mut parsed = ParsedGit {
        targets: Vec::new(),
        subcommand: String::new(),
        args: Vec::new(),
        target_repo_certain: !argv[..start].iter().any(|token| TARGET_ENV_PREFIXES.iter().any(|prefix| token.starts_with(prefix))),
        config: Vec::new(),
    };
    let mut i = start + 1;
    while i < argv.len() {
        let token = argv[i].as_str();
        if token == "-C" {
            let Some(value) = argv.get(i + 1) else { return Some(parsed) };
            if value.contains(EXPANSION_CHARS) {
                parsed.target_repo_certain = false;
            }
            parsed.targets.push(value.clone());
            i += 2;
            continue;
        }
        if VALUE_OPTIONS.contains(&token) {
            if TARGET_OPTIONS.contains(&token) {
                parsed.target_repo_certain = false;
            }
            if token == "-c" {
                if let Some(value) = argv.get(i + 1) {
                    parsed.config.push(value.clone());
                }
            }
            i += 2;
            continue;
        }
        if token.starts_with("--git-dir=") || token.starts_with("--work-tree=") || token.starts_with("--namespace=") {
            if !token.starts_with("--namespace=") {
                parsed.target_repo_certain = false;
            }
            i += 1;
            continue;
        }
        if token == "--" {
            i += 1;
            break;
        }
        if token.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    if let Some(subcommand) = argv.get(i) {
        parsed.subcommand = subcommand.clone();
        parsed.args = argv[i + 1..].to_vec();
    }
    Some(parsed)
}

/// Python `PurePath(text).name` — 마지막 비지 않은 마디(`.` 는 버린다). Windows 꼴은 `\` 도 구분자다.
fn path_name(text: &str, os: Os) -> String {
    let separators: &[char] = if os == Os::Windows { &['/', '\\'] } else { &['/'] };
    text.split(separators).rev().find(|part| !part.is_empty() && *part != ".").unwrap_or("").to_string()
}

/// 기존 브랜치·커밋을 물을 저장소. 대상을 정적으로 정하지 못한 호출은 None 이고, 조회가 필요한 형태는 파괴 형태로 본다.
type RefTarget<'r> = Option<(&'r dyn GitRunner, &'r Path)>;

fn checkout_form(args: &[String], target: RefTarget) -> Result<Option<DestructiveForm>, EngineError> {
    let parsed = git_arguments(args, "bB", &["--orphan", "--pathspec-from-file"], None);
    if option_given(&parsed, &["-b", "-B", "--orphan", "-t", "--track"]) {
        return Ok(Some(BRANCH_CREATE));
    }
    if option_given(&parsed, &["-f", "--force", "-p", "--patch", "--pathspec-from-file"]) {
        return Ok(Some(DISCARD_CHANGES));
    }
    if parsed.paths.as_ref().is_some_and(|paths| !paths.is_empty()) || parsed.operands.len() > 1 {
        return Ok(Some(DISCARD_CHANGES));
    }
    let Some(name) = parsed.operands.first().filter(|name| name.as_str() != "-") else { return Ok(None) };
    let Some((git, repo)) = target else { return Ok(Some(UNRESOLVED_REF)) };
    // 커밋으로 풀리는 이름만 전환이다. 그 밖은 git 이 경로 복원이나 원격 추적 브랜치 추측 생성으로 읽는다.
    Ok((!commit_exists(git, repo, name)?).then_some(UNKNOWN_CHECKOUT_NAME))
}

fn switch_form(args: &[String], target: RefTarget) -> Result<Option<DestructiveForm>, EngineError> {
    let parsed = git_arguments(args, "cC", &["--create", "--force-create", "--orphan"], None);
    if option_given(&parsed, &["-c", "-C", "--create", "--force-create", "--orphan", "-t", "--track"]) {
        return Ok(Some(BRANCH_CREATE));
    }
    if option_given(&parsed, &["-f", "--force", "--discard-changes"]) {
        return Ok(Some(DISCARD_CHANGES));
    }
    if option_given(&parsed, &["-d", "--detach"]) || parsed.operands.is_empty() || parsed.operands[0] == "-" {
        return Ok(None);
    }
    let Some((git, repo)) = target else { return Ok(Some(UNRESOLVED_REF)) };
    Ok((!local_branch_exists(git, repo, &parsed.operands[0])?).then_some(UNKNOWN_LOCAL_BRANCH))
}

fn worktree_form(args: &[String], target: RefTarget, os: Os) -> Result<Option<DestructiveForm>, EngineError> {
    let parsed = git_arguments(args, "bB", &["--orphan", "--reason", "--expire"], None);
    match parsed.operands.first().map(String::as_str) {
        Some("remove") => return Ok(Some(SLOT_REMOVE)),
        Some("move") => return Ok(Some(SLOT_MOVE)),
        Some("add") => {}
        _ => return Ok(None),
    }
    if option_given(&parsed, &["-b", "-B", "--orphan"]) {
        return Ok(Some(BRANCH_CREATE));
    }
    let rest = &parsed.operands[1..];
    if option_given(&parsed, &["-d", "--detach"]) || rest.is_empty() {
        return Ok(None);
    }
    let Some((git, repo)) = target else { return Ok(Some(UNRESOLVED_REF)) };
    // commit-ish 가 커밋으로 풀리지 않으면 원격 추적 브랜치 추측 생성이고, 생략하면 경로 끝 이름의 브랜치를 쓰되 없으면 만든다.
    if rest.len() > 1 {
        return Ok((!commit_exists(git, repo, &rest[1])?).then_some(UNKNOWN_LOCAL_BRANCH));
    }
    Ok((!local_branch_exists(git, repo, &path_name(&rest[0], os))?).then_some(BRANCH_CREATE))
}

/// `_git_destructive_form` — 파괴 가능 서브커맨드 호출이 파괴 형태인지(가드 표 13개). 셸 변수·명령 치환이 든 인자는 형태를
/// 정적으로 풀 수 없다.
fn destructive_form(subcommand: &str, args: &[String], target: RefTarget, os: Os) -> Result<Option<DestructiveForm>, EngineError> {
    let pure: Option<fn(&[String]) -> Option<DestructiveForm>> = match subcommand {
        "branch" => Some(branch_form),
        "reset" => Some(reset_form),
        "restore" => Some(restore_form),
        "clean" => Some(clean_form),
        "stash" => Some(stash_form),
        "push" => Some(push_form),
        "update-ref" => Some(update_ref_form),
        "symbolic-ref" => Some(symbolic_ref_form),
        "checkout-index" => Some(checkout_index_form),
        "read-tree" => Some(read_tree_form),
        "checkout" | "switch" | "worktree" => None,
        _ => return Ok(None),
    };
    if args.iter().any(|value| value.contains(EXPANSION_CHARS)) {
        return Ok(Some(UNRESOLVED_ARGUMENTS));
    }
    match (pure, subcommand) {
        (Some(judge), _) => Ok(judge(args)),
        (None, "checkout") => checkout_form(args, target),
        (None, "switch") => switch_form(args, target),
        (None, _) => worktree_form(args, target, os),
    }
}

/// ASCII 낱말 글자·`.`·`-` 가 아닌 글자(또는 글 머리) 뒤인가(Python `(?<![A-Za-z0-9_.-])`).
fn word_boundary_before(text: &str, at: usize) -> bool {
    text[..at].chars().next_back().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-'))
}

/// `_INDIRECT_GIT_CALL` — `git` 과 그 뒤 `[ \t]+` 로 이어진 인자 낱말들(`(?<![A-Za-z0-9_.-])git((?:[ \t]+[^\s;&|()<>'",\[\]]+)*)`).
fn indirect_git_calls(text: &str) -> Vec<Vec<String>> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with(GIT_WORD) && word_boundary_before(text, at) {
            let mut end = at + GIT_WORD.len();
            loop {
                let mut spaced = end;
                while spaced < bytes.len() && matches!(bytes[spaced], b' ' | b'\t') {
                    spaced += 1;
                }
                if spaced == end {
                    break;
                }
                let word_end = text[spaced..]
                    .char_indices()
                    .find(|(_, c)| py_isspace(*c) || INDIRECT_ARGUMENT_STOPS.contains(c))
                    .map_or(text.len(), |(offset, _)| spaced + offset);
                if word_end == spaced {
                    break;
                }
                end = word_end;
            }
            let mut argv = vec![GIT_WORD.to_string()];
            argv.extend(text[at + GIT_WORD.len()..end].split(py_isspace).filter(|word| !word.is_empty()).map(str::to_string));
            found.push(argv);
            at = end;
            continue;
        }
        at += text[at..].chars().next().map_or(1, char::len_utf8);
    }
    found
}

fn is_quote(c: char) -> bool {
    c == '\'' || c == '"'
}

/// `_QUOTED_LITERAL.findall(text)` — 같은 따옴표로 둘러싼 글(`(['"])([^'"]*)\1`).
fn quoted_literals(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if is_quote(chars[at]) {
            if let Some(close) = (at + 1..chars.len()).find(|index| is_quote(chars[*index])) {
                if chars[close] == chars[at] {
                    found.push(chars[at + 1..close].iter().collect());
                    at = close + 1;
                    continue;
                }
            }
        }
        at += 1;
    }
    found
}

/// `_INDIRECT_GIT_LIST_CALL` — 해석기 코드의 argv 목록 꼴(`['git', 'branch', '-D', 'x']`·`('git', ['reset', '--hard'])`).
fn indirect_git_list_calls(text: &str) -> Vec<Vec<String>> {
    let chars: Vec<char> = text.chars().collect();
    let skip_space = |mut index: usize| {
        while index < chars.len() && py_isspace(chars[index]) {
            index += 1;
        }
        index
    };
    let mut found = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let opener = chars[at];
        let named_git = chars.get(at + 1..at + 4).is_some_and(|name| name.iter().copied().eq(GIT_WORD.chars()));
        if is_quote(opener) && named_git && chars.get(at + 4) == Some(&opener) {
            let start = at + 5;
            let mut end = start;
            loop {
                let mut index = skip_space(end);
                if chars.get(index) != Some(&',') {
                    break;
                }
                index = skip_space(index + 1);
                if chars.get(index) == Some(&'[') {
                    index += 1;
                }
                index = skip_space(index);
                let Some(&quote) = chars.get(index).filter(|c| is_quote(**c)) else { break };
                let Some(close) = (index + 1..chars.len()).find(|position| is_quote(chars[*position])) else { break };
                if chars[close] != quote {
                    break;
                }
                end = close + 1;
            }
            let mut argv = vec![GIT_WORD.to_string()];
            argv.extend(quoted_literals(&chars[start..end].iter().collect::<String>()));
            found.push(argv);
            at = end;
            continue;
        }
        at += 1;
    }
    found
}

/// `_indirect_git_destructive_argvs(text)` — 셸·코드 글 속 git 호출 가운데 대상 미확정으로 읽어 파괴 형태인 것의 argv.
pub(crate) fn indirect_git_destructive_argvs(text: &str, os: Os) -> Vec<Vec<String>> {
    let mut argvs = Vec::new();
    for argv in indirect_git_calls(text).into_iter().chain(indirect_git_list_calls(text)) {
        let Some(parsed) = parse_git_argv(&argv, os) else { continue };
        // 조회 없는 판정(대상 None)은 git 을 부르지 않아 실패하지 않는다.
        if matches!(destructive_form(&parsed.subcommand, &parsed.args, None, os), Ok(Some(_))) {
            argvs.push(argv);
        }
    }
    argvs
}

impl Guard<'_> {
    /// `_git_invocation(cwd, argv)` — `-C` 를 차례로 적용한 대상 저장소(실경로)와 서브커맨드. git 낱말이 없으면 None.
    pub(crate) fn git_invocation(&self, cwd: &Path, argv: &[String]) -> Result<Option<GitInvocation>, EngineError> {
        let Some(parsed) = parse_git_argv(argv, self.site.os) else { return Ok(None) };
        let mut target = cwd.to_path_buf();
        for value in &parsed.targets {
            let path = PathBuf::from(expand_user(self.ctx, self.site, value)?);
            target = if path.is_absolute() { path } else { target.join(path) };
        }
        Ok(Some(GitInvocation {
            cwd: crate::paths::resolve_lenient(&target)?,
            subcommand: parsed.subcommand,
            args: parsed.args,
            target_repo_certain: parsed.target_repo_certain,
            config: parsed.config,
        }))
    }

    /// `_git_alias_resolved` — git alias 를 대상 저장소 설정(과 전역 `-c`)으로 풀어 실제 서브커맨드 호출을 돌려준다. 가드 표의
    /// 서브커맨드는 git 명령이라 alias 로 가릴 수 없고, git 명령 이름과 겹치는 alias 는 git 이 무시하므로 풀지 않는다. `!` 셸
    /// alias 는 본문 속 git 파괴 호출을 대상 미확정 호출로 돌려준다.
    fn alias_resolved(&self, invocation: &GitInvocation) -> Result<GitInvocation, EngineError> {
        let git = self.ctx.git;
        let mut seen: Vec<String> = Vec::new();
        let mut current = invocation.clone();
        while !current.subcommand.is_empty()
            && !MUTATION_SUBCOMMANDS.contains(&current.subcommand.as_str())
            && !seen.contains(&current.subcommand)
        {
            seen.push(current.subcommand.clone());
            let Some(value) = alias_value(git, &current.cwd, &current.config, &current.subcommand)? else { return Ok(current) };
            if command_names(git, &current.cwd)?.contains(&current.subcommand) {
                return Ok(current);
            }
            if let Some(body) = value.strip_prefix('!') {
                let Some(hidden) = indirect_git_destructive_argvs(body, self.site.os).into_iter().next() else { return Ok(current) };
                let Some(inner) = self.git_invocation(&current.cwd, &hidden)? else { return Ok(current) };
                return Ok(GitInvocation { target_repo_certain: false, config: current.config, ..inner });
            }
            // 따옴표가 닫히지 않은 alias 는 git 도 "bad alias" 로 실행하지 않는다 — 풀 형태가 없다.
            let Ok(words) = shlex_split(&value) else { return Ok(current) };
            let Some((first, rest)) = words.split_first() else { return Ok(current) };
            let mut args = rest.to_vec();
            args.extend(current.args.iter().cloned());
            current = GitInvocation { subcommand: first.clone(), args, ..current };
        }
        Ok(current)
    }

    /// `judge_git_check` — git 호출 하나의 실행 위치 안전성 판정. `cwd_certain` 거짓은 셸 판독이 실행 위치를 증명하지 못한 호출.
    pub(crate) fn judge_git_check(&self, cwd: &Path, argv: &[String], cwd_certain: bool) -> Result<Judgment, EngineError> {
        let Some(invocation) = self.git_invocation(cwd, argv)? else {
            return Ok(judgment(Verdict::Ok, Identity::NonRepo, "git 호출이 아님".into()));
        };
        let (identity, repo_root, pm_home) = self.target_repo_identity(&invocation.cwd)?;
        let mut target_certain = cwd_certain && invocation.target_repo_certain;
        let containing = match &repo_root {
            Some(root) => crate::lease_store::slot_containing(&self.ctx.home.root, root)?.is_some(),
            None => false,
        };
        if identity.is_protected() || containing || !target_certain {
            let resolved = if target_certain { self.alias_resolved(&invocation)? } else { invocation.clone() };
            target_certain = target_certain && resolved.target_repo_certain;
            let target: RefTarget = if target_certain { Some((self.ctx.git, &invocation.cwd)) } else { None };
            if let Some(form) = destructive_form(&resolved.subcommand, &resolved.args, target, self.site.os)? {
                let place = repo_root.as_ref().unwrap_or(&invocation.cwd);
                let location = if target_certain {
                    format!("대상={} (정체={})", display(place), identity.as_str())
                } else {
                    "대상을 정적으로 정할 수 없어 슬롯·공용 저장소일 수 있음".to_string()
                };
                let mut shown = vec![GIT_WORD.to_string(), resolved.subcommand.clone()];
                shown.extend(resolved.args.iter().cloned());
                return Ok(Judgment {
                    verdict: Verdict::Deny,
                    cwd_identity: identity,
                    destructive: true,
                    case: Some(if target_certain { form.case } else { GuardCase::FolderUnknown }),
                    reason: format!("손 git {} — `{}` {location}", form.label, shown.join(" ")),
                });
            }
            if let Some(root) = repo_root.as_ref().filter(|_| target_certain && git_writes_slot(&resolved.subcommand, &resolved.args)) {
                if let Some(owner) = self.slot_write_judgment(root)?.filter(|owner| owner.verdict == Verdict::Deny) {
                    return Ok(Judgment { cwd_identity: identity, reason: format!("git {} — {}", resolved.subcommand, owner.reason), ..owner });
                }
            }
        }
        let subcommand = invocation.subcommand.as_str();
        if !MUTATION_SUBCOMMANDS.contains(&subcommand) {
            let shown = if subcommand.is_empty() { "<missing>" } else { subcommand };
            return Ok(judgment(Verdict::Ok, identity, format!("git {shown}는 mutation 가드 대상이 아님")));
        }
        if !invocation.target_repo_certain {
            return Ok(judgment(
                Verdict::Warn,
                identity,
                "GIT_DIR/work-tree 지정 또는 변수 -C 로 실제 mutation 대상 저장소를 단일 증명할 수 없음".into(),
            ));
        }
        if identity == Identity::Slot {
            let root = repo_root.as_ref().map(|root| display(root)).unwrap_or_else(|| "None".into());
            return Ok(judgment(Verdict::Ok, identity, format!("등록된 활성 linked worktree 대상 저장소={root} — git {subcommand} 허용")));
        }
        if let (Identity::PmHome, Some(root), Some(home)) = (identity, &repo_root, &pm_home) {
            let pathspecs = git_pathspecs(subcommand, &invocation.args);
            let dangerous = self.dangerous_cross_repo_pathspecs(home, root, &invocation.cwd, &pathspecs)?;
            if !dangerous.is_empty() {
                return Ok(judgment(
                    Verdict::Deny,
                    identity,
                    format!(
                        "PM 홈에서 등록 worktree와 양쪽에 실재하는 코드 경로({})를 git {subcommand} 하려 함 — 대상 worktree cwd에서 다시 실행하라",
                        dangerous.join(", ")
                    ),
                ));
            }
        }
        let shown = display(repo_root.as_ref().unwrap_or(&invocation.cwd));
        Ok(judgment(Verdict::Warn, identity, format!("git {subcommand} 실행 대상 저장소={shown} (정체={}) — 의도한 repo인지 확인", identity.as_str())))
    }
}

/// 멈춤 거부가 아닌 판정.
pub(crate) fn judgment(verdict: Verdict, identity: Identity, reason: String) -> Judgment {
    Judgment { verdict, cwd_identity: identity, destructive: false, case: None, reason }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').filter(|word| !word.is_empty()).map(str::to_string).collect()
    }

    /// 전역 옵션·`-C`·앞붙임 환경 변수의 대상 확실성(Python `_git_invocation` 의 글 몫).
    #[test]
    fn git_argv_parsing_follows_python() {
        let parsed = parse_git_argv(&words("git -C a -C $B -c alias.x=y --no-pager reset --hard"), Os::Other).unwrap();
        assert_eq!((parsed.targets, parsed.subcommand.as_str(), parsed.args, parsed.target_repo_certain), (words("a $B"), "reset", words("--hard"), false));
        assert_eq!(parsed.config, words("alias.x=y"));
        let parsed = parse_git_argv(&words("GIT_DIR=/x git status"), Os::Other).unwrap();
        assert!(!parsed.target_repo_certain);
        for text in ["git --git-dir=/x status", "git --work-tree /x status"] {
            assert!(!parse_git_argv(&words(text), Os::Other).unwrap().target_repo_certain, "{text}");
        }
        assert!(parse_git_argv(&words("git --namespace=n status"), Os::Other).unwrap().target_repo_certain);
        let parsed = parse_git_argv(&words("git -C"), Os::Other).unwrap();
        assert_eq!((parsed.subcommand.as_str(), parsed.targets.len()), ("", 0));
        let parsed = parse_git_argv(&words("git -- branch -D x"), Os::Other).unwrap();
        assert_eq!(parsed.subcommand, "branch");
        assert!(parse_git_argv(&words("echo hi"), Os::Other).is_none());
        // D7: 이름은 대소문자를 가리지 않고 끝 `.exe` 를 뗀다.
        assert_eq!(parse_git_argv(&words("GIT.EXE reset --hard"), Os::Other).unwrap().subcommand, "reset");
    }

    /// 간접 글의 git 호출 두 꼴(Python `_INDIRECT_GIT_CALL`·`_INDIRECT_GIT_LIST_CALL`)과 파괴 형태 고르기.
    #[test]
    fn indirect_git_calls_follow_python_patterns() {
        assert_eq!(indirect_git_calls("cd x && git reset --hard; git status"), [words("git reset --hard"), words("git status")]);
        assert_eq!(indirect_git_calls("legit x git\tbranch -D 'main'"), [words("git branch -D")]);
        assert_eq!(indirect_git_calls("github"), [words("git")]);
        assert_eq!(
            indirect_git_list_calls("subprocess.run(['git', 'branch', '-D', 'main'])"),
            [words("git branch -D main")]
        );
        assert_eq!(indirect_git_list_calls(r#"("git", ["reset", "--hard"])"#), [words("git reset --hard")]);
        assert_eq!(indirect_git_list_calls(r#"'git', "x'"#), [words("git")]);
        assert_eq!(quoted_literals(r#"'a', "b", 'c""#), ["a", "b"]);
        let argvs = indirect_git_destructive_argvs("import subprocess; subprocess.run(['git', 'branch', '-D', 'main']); git status", Os::Other);
        assert_eq!(argvs, [words("git branch -D main")]);
        assert_eq!(indirect_git_destructive_argvs("git checkout main", Os::Other), [words("git checkout main")], "대상을 모르면 전환도 파괴");
        assert!(indirect_git_destructive_argvs("git log; git stash list", Os::Other).is_empty());
    }

    /// 조회 없는 형태 판정 — 셸 펼침이 든 인자, 대상 없이 이름 확인이 필요한 형태, worktree 의 슬롯 지우기·옮기기.
    #[test]
    fn destructive_forms_without_a_target_repository() {
        let form = |text: &str| {
            let argv = words(text);
            destructive_form(&argv[0], &argv[1..], None, Os::Other).unwrap().map(|form| (form.label, form.case))
        };
        assert_eq!(form("branch -D $B"), Some((UNRESOLVED_ARGUMENTS.label, GuardCase::LiteralArguments)));
        assert_eq!(form("checkout main"), Some((UNRESOLVED_REF.label, GuardCase::FolderUnknown)));
        assert_eq!(form("checkout -"), None);
        assert_eq!(form("checkout -- a.txt"), Some((DISCARD_CHANGES.label, GuardCase::AskUser)));
        assert_eq!(form("switch -"), None);
        assert_eq!(form("switch -c x"), Some((BRANCH_CREATE.label, GuardCase::BranchCreate)));
        assert_eq!(form("worktree remove ../code_1"), Some(("슬롯 지우기", GuardCase::SlotRemove)));
        assert_eq!(form("worktree move a b"), Some(("슬롯 옮기기", GuardCase::AskUser)));
        assert_eq!(form("worktree add ../x"), Some((UNRESOLVED_REF.label, GuardCase::FolderUnknown)));
        assert_eq!(form("worktree list"), None);
        assert_eq!(form("status"), None);
        assert_eq!(path_name("../x/", Os::Other), "x");
        assert_eq!(path_name("a\\b", Os::Windows), "b");
        assert_eq!(path_name("a\\b", Os::Other), "a\\b");
    }
}
