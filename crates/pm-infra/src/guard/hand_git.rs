//! 손으로 부른 git 과 사용자의 확인이 필요한 명령의 판정 (ADR-0117).
//!
//! 대상 폴더는 경로와 `.git` 이 있는지로만 정하고 git 을 부르지 않는다. 막는 자리는 훅을 건 PM 홈, 그 board, `work/` 와 `.repos/` 아래다. 거절 글은
//! 대신할 `pm` 명령을 담고, 명령의 값은 대여 기록과 세션 기록에서 채운다.

use super::role::{command_refusal, place_in, Place};
use super::{expand_user, Guard};
use crate::areas_store::{registered_repo_names, repo_ask, repo_release};
use crate::git_scope::scope_relpath;
use crate::paths::{repos_dir, tickets_dir, work_dir};
use crate::pool_store::read_records;
use pm_core::ask_rules::{command_asks, parse_ask};
use pm_core::exit::EngineError;
use pm_core::git_policy::{git_arguments, hand_git, GuardCase, HandGit, Instead, Judgment, Verdict};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::shell_command::{command_name, only_shows, ENGINE_COMMAND_NAME};
use pm_core::shell_policy::shlex_split;
use pm_core::shell_read::ShellGitInvocation;
use pm_core::shell_render::shlex_join;
use pm_core::worktree_records::SessionRow;
use pm_pycompat::pyfmt::py_isspace;
use std::path::{Path, PathBuf};

/// 전역 옵션 가운데 값 하나를 받는 것.
const VALUE_OPTIONS: &[&str] = &["-c", "--config-env", "--git-dir", "--work-tree", "--namespace"];
/// 대상 저장소를 바꾸는 전역 옵션.
const TARGET_OPTIONS: &[&str] = &["--git-dir", "--work-tree"];
/// 셸이 펼치는 글자.
pub(super) const EXPANSION_CHARS: [char; 2] = ['$', '`'];
const GIT_WORD: &str = "git";
const GIT_MARKER: &str = ".git";
/// 간접 글의 git 호출에서 인자 낱말이 될 수 없는 글자(Python `[^\s;&|()<>'",\[\]]`).
const INDIRECT_ARGUMENT_STOPS: &[char] = &[';', '&', '|', '(', ')', '<', '>', '\'', '"', ',', '[', ']'];

/// 대상 폴더를 모르는 되돌릴 수 있는 손 git 의 알림. 상수라서 하네스마다 세션에 한 번만 보인다.
const UNKNOWN_FOLDER: &str = "손 git 의 대상 폴더를 알 수 없어 막지 않았다. PM 홈, board, 작업 폴더의 커밋은 `pm session submit` 으로 한다.";
const ASK_PM: &str = "pm session send pm '<부탁>'";
const HEAD: &str = "손 git 은 쓰지 않는다.";

/// 전역 옵션을 걷은 git argv. `targets` 는 `-C` 값들(차례대로, 펼치기 전 글).
pub(super) struct ParsedGit {
    pub targets: Vec<String>,
    subcommand: String,
    args: Vec<String>,
    /// `--git-dir`, `--work-tree` 로 대상을 바꾸지 않았다.
    certain: bool,
}

/// 첫 git 낱말 뒤의 전역 옵션과 `-C` 를 걷어 서브커맨드를 찾는다. 모르는 전역 옵션은 한 낱말 옵션으로 본다.
pub(super) fn parse_git_argv(argv: &[String], os: Os) -> Option<ParsedGit> {
    let start = argv.iter().position(|token| command_name(token, os) == GIT_WORD)?;
    let mut parsed = ParsedGit { targets: Vec::new(), subcommand: String::new(), args: Vec::new(), certain: true };
    let mut i = start + 1;
    while let Some(token) = argv.get(i).map(String::as_str) {
        if token == "-C" {
            parsed.targets.extend(argv.get(i + 1).cloned());
            i += 2;
        } else if VALUE_OPTIONS.contains(&token) {
            parsed.certain &= !TARGET_OPTIONS.contains(&token);
            i += 2;
        } else if token == "--" {
            i += 1;
            break;
        } else if token.starts_with('-') {
            parsed.certain &= !TARGET_OPTIONS.iter().any(|option| token.strip_prefix(option).is_some_and(|rest| rest.starts_with('=')));
            i += 1;
        } else {
            break;
        }
    }
    if let Some(subcommand) = argv.get(i) {
        parsed.subcommand = subcommand.clone();
        parsed.args = argv[i + 1..].to_vec();
    }
    Some(parsed)
}

impl ParsedGit {
    /// 이 호출이 하는 손 git 들. `submodule foreach` 면 안에서 도는 것들이다.
    fn hands(&self, os: Os) -> Vec<HandGit> {
        let leading = git_arguments(&self.args, "", &["--path"], Some(1)).operands;
        if self.subcommand != "submodule" || leading.first().is_none_or(|first| first != "foreach") {
            return hand_git(&self.subcommand, &self.args).into_iter().collect();
        }
        let inner = indirect_git_calls(&leading[1..].join(" "));
        inner.iter().filter_map(|argv| parse_git_argv(argv, os)).filter_map(|inner| hand_git(&inner.subcommand, &inner.args)).collect()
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

/// 셸·코드 글 속 git 호출 가운데 되돌릴 수 없는 꼴의 argv.
pub(super) fn indirect_lost_git(text: &str, os: Os) -> Vec<Vec<String>> {
    let lost = |argv: &Vec<String>| parse_git_argv(argv, os).is_some_and(|parsed| parsed.hands(os).iter().any(|hand| hand.lost));
    indirect_gits(text).into_iter().filter(lost).collect()
}

/// 셸·코드 글 속 git 호출의 argv.
pub(super) fn indirect_gits(text: &str) -> Vec<Vec<String>> {
    indirect_git_calls(text).into_iter().chain(indirect_git_list_calls(text)).collect()
}

/// 손 git 을 막는 저장소.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Guarded {
    Home,
    Board,
    /// 대여 행의 `slot` 글(`work/<이름>`).
    Slot(String),
    /// 공용 저장소의 이름.
    Shared(String),
}

/// 폴더에서 부른 git 이 바꾸는 저장소. 막지 않는 폴더면 None.
pub(crate) fn guarded_repo(home: &Home, folder: &Path) -> Result<Option<Guarded>, EngineError> {
    match place_in(home, &folder.join(GIT_MARKER))? {
        Place::Slot { slot, .. } => return Ok(Some(Guarded::Slot(slot))),
        Place::TestCopy { .. } | Place::Outside => return Ok(None),
        Place::Round { .. } | Place::Home(_) => {}
    }
    if let Some(rel) = scope_relpath(&repos_dir(home), folder)?.filter(|rel| rel != ".") {
        let name = rel.split('/').next().unwrap_or_default();
        return Ok(Some(Guarded::Shared(name.strip_suffix(GIT_MARKER).unwrap_or(name).to_string())));
    }
    for ancestor in crate::paths::resolve_lenient(folder)?.ancestors() {
        let Some(rel) = scope_relpath(&home.root, ancestor)? else { break };
        if crate::fs::exists(&ancestor.join(GIT_MARKER))? {
            let board = scope_relpath(&home.board_root, ancestor)?.as_deref() == Some(".");
            return Ok(if rel == "." { Some(Guarded::Home) } else { board.then_some(Guarded::Board) });
        }
    }
    Ok(None)
}

/// 대상 폴더를 읽은 결과.
enum Folder {
    At(PathBuf),
    /// 이름의 일부만 알지만, 막는 자리 밖인 것은 안다.
    Elsewhere,
    Unknown,
}

/// 거절 글에 채울 값. 모르는 것은 `<…>` 그대로다.
struct Fill<'a> {
    row: Option<&'a SessionRow>,
    task: String,
    slot: String,
    repo: String,
    number: String,
    cluster: String,
    /// 역할 세션이 그 작업 폴더에서 맡은 티켓.
    ticket: String,
}

/// 거절 글의 한 줄. `Say` 는 명령이 아닌 글이다.
enum Line {
    Run(String),
    Say(String),
}

impl Fill<'_> {
    fn is_role(&self) -> bool {
        self.row.is_some_and(|row| !row.is_pm())
    }

    fn submit(&self) -> String {
        if self.is_role() { format!("pm session submit {}", self.ticket) } else { "pm session submit '<제목>'".to_string() }
    }

    fn slot_lines(&self, instead: Instead, call: &GitCall) -> Vec<Line> {
        let Fill { task, slot, repo, number, cluster, .. } = self;
        let finish = format!("pm finish --cluster {cluster} --task {task} --why '<까닭>'");
        let one = |text: String| vec![Line::Run(text)];
        match instead {
            Instead::Push => {
                if let Some(branch) = &call.protected {
                    return one(format!("pm release push {branch} --repo {repo} --commit <커밋>"));
                }
                let mut lines = one(finish);
                if !self.is_role() {
                    lines.extend([Line::Say("통합 브랜치에 바로 한 커밋이면:".to_string()), Line::Run("pm session submit".to_string())]);
                }
                lines
            }
            Instead::Tag if call.lost => one(format!("pm release run --repo {repo} -- {}", call.shown)),
            Instead::Tag => one(format!("pm release push <태그> --repo {repo} --commit <커밋>")),
            Instead::Merge => one(finish),
            Instead::Rebase | Instead::Receive => one(format!("pm worktree rebase {slot}")),
            Instead::CallOff => one(format!("pm worktree rebase {slot} --abort")),
            Instead::Branch => one(format!("pm config task branch {task} {slot} <브랜치> --from <부모>")),
            Instead::Switch => one(format!("pm worktree switch {slot} <브랜치>")),
            Instead::AddFolder => one(format!("pm config alloc {repo} --task {task}")),
            Instead::RemoveFolder => one(format!("pm config worktree remove {slot} --user-ack {slot}")),
            Instead::PruneFolders => one("pm config worktree prune-stale".to_string()),
            Instead::Folders => one(format!("pm worktree sync --repo {repo} --slot {number} --add-folders <폴더>")),
            Instead::Inner => one(format!("pm worktree sync --repo {repo} --slot {number}")),
            _ => self.common_lines(instead, call),
        }
    }

    /// PM 홈과 board. 대신할 명령이 없으면 그 일의 이름이다.
    fn home_lines(&self, instead: Instead, call: &GitCall) -> Result<Vec<Line>, &'static str> {
        Ok(match instead {
            Instead::Push => vec![Line::Run(self.submit())],
            Instead::Merge | Instead::Rebase | Instead::CallOff | Instead::Receive | Instead::Inner => vec![Line::Run(format!("pm bootstrap --task {}", self.task))],
            Instead::Tag => return Err("PM 홈의 태그"),
            Instead::Branch | Instead::Switch => return Err("PM 홈의 브랜치 바꾸기"),
            Instead::AddFolder | Instead::RemoveFolder | Instead::PruneFolders | Instead::Folders => return Err("PM 홈의 작업 폴더"),
            _ => self.common_lines(instead, call),
        })
    }

    fn common_lines(&self, instead: Instead, call: &GitCall) -> Vec<Line> {
        match instead {
            Instead::Remove if call.ticket_file => vec![Line::Run("pm board discard <티켓> --reason '<까닭>'".to_string())],
            Instead::Remove => vec![Line::Run(format!("pm session remove {}", call.file))],
            Instead::Move => vec![Line::Say("mv <옛 자리> <새 자리>".to_string()), Line::Run(format!("{} --add <옛 자리> --add <새 자리>", self.submit()))],
            Instead::Undo => vec![Line::Say("고치는 도구로 되돌린다. 앞의 글은 `git show HEAD:<파일>` 로 본다. 명령으로 고친 기록이면:".to_string()), Line::Run("pm undo".to_string())],
            _ => vec![Line::Run(self.submit())],
        }
    }
}

/// 거절 글에 쓰는 그 호출의 값.
struct GitCall {
    shown: String,
    lost: bool,
    /// 올리려는 보호 브랜치.
    protected: Option<String>,
    /// 지울 파일. 하나로 정해지지 않으면 `<파일>` 이다.
    file: String,
    ticket_file: bool,
}

impl Guard<'_> {
    /// 손 git 호출 하나의 판정. 막지 않는 호출이면 None 이다. 대상 폴더를 모르면 되돌릴 수 없는 꼴만 막는다.
    pub(crate) fn judge_hand_git(&self, call: &ShellGitInvocation, row: Option<&SessionRow>) -> Result<Option<Judgment>, EngineError> {
        let Some(parsed) = parse_git_argv(&call.argv, self.site.os) else { return Ok(None) };
        let hands = parsed.hands(self.site.os);
        let Some(hand) = hands.iter().find(|hand| hand.lost).or(hands.first()) else { return Ok(None) };
        let folder = match self.git_folder(call, &parsed)? {
            Folder::At(folder) => folder,
            Folder::Elsewhere => return Ok(None),
            Folder::Unknown if hand.lost => {
                let reason = format!("대상 폴더를 알 수 없는 `{}`", shown(&parsed));
                return Ok(Some(Judgment { verdict: Verdict::Deny, case: Some(GuardCase::FolderUnknown), reason }));
            }
            Folder::Unknown => return Ok(Some(Judgment { verdict: Verdict::Warn, case: None, reason: UNKNOWN_FOLDER.to_string() })),
        };
        let Some(repo) = guarded_repo(&self.ctx.home, &folder)? else { return Ok(None) };
        let mut hand = *hand;
        // 낱말 하나짜리 checkout 이 있는 파일을 가리키면 브랜치 바꾸기가 아니라 고친 것을 버리기다.
        if parsed.subcommand == "checkout" && hand.instead == Instead::Switch {
            let words = git_arguments(&parsed.args, "", &[], None).operands;
            if let [only] = words.as_slice() {
                if !only.contains(['*', '?', '[']) && crate::fs::exists(&folder.join(only))? {
                    hand.instead = Instead::Undo;
                }
            }
        }
        let reason = self.instead_text(&repo, &folder, &parsed, hand, row)?;
        Ok(Some(Judgment { verdict: Verdict::Deny, case: Some(GuardCase::HandGit), reason }))
    }

    fn git_folder(&self, call: &ShellGitInvocation, parsed: &ParsedGit) -> Result<Folder, EngineError> {
        let named = parsed.targets.iter().all(|value| !value.contains(EXPANSION_CHARS));
        if !(call.target_repo_certain && parsed.certain && named) {
            // `git -C /tmp/lab/$n` 은 앞의 고정 폴더로 본다.
            return Ok(match parsed.targets.as_slice() {
                [only] if parsed.certain && self.fixed_folder_is_elsewhere(only)? => Folder::Elsewhere,
                _ => Folder::Unknown,
            });
        }
        let mut folder = call.cwd.clone();
        for value in &parsed.targets {
            folder = folder.join(expand_user(self.ctx, self.site, value)?);
        }
        Ok(Folder::At(folder))
    }

    /// 셸이 펼치는 글자 앞의 절대 폴더가 PM 홈 밖이고, 그 아래에 PM 홈이 있지도 않은가.
    fn fixed_folder_is_elsewhere(&self, value: &str) -> Result<bool, EngineError> {
        let Some(at) = value.find(EXPANSION_CHARS) else { return Ok(false) };
        let Some(slash) = value[..at].rfind('/').filter(|slash| *slash > 0) else { return Ok(false) };
        let folder = PathBuf::from(expand_user(self.ctx, self.site, &value[..slash])?);
        let home = &self.ctx.home.root;
        Ok(folder.is_absolute() && !value[at..].contains("..") && scope_relpath(home, &folder)?.is_none() && scope_relpath(&folder, home)?.is_none())
    }

    fn fill<'a>(&self, repo: &Guarded, row: Option<&'a SessionRow>) -> Result<Fill<'a>, EngineError> {
        let records = read_records(&self.ctx.home)?;
        let slot = match repo {
            Guarded::Slot(slot) => Some(slot.as_str()),
            _ => None,
        };
        let lease = slot.and_then(|slot| records.lease(slot));
        let named = slot.and_then(|slot| slot.rsplit('/').next()).and_then(|name| name.rsplit_once('_'));
        let only_task = match records.tasks.as_slice() {
            [task] => Some(task.name.clone()),
            _ => None,
        };
        let works = || records.sessions.iter().flat_map(|row| &row.work).filter(|work| slot.is_some() && work.slot.as_deref() == slot);
        let of_ticket = |ticket: &str| crate::ticket_store::cluster_of_record(&self.ctx.home, ticket, self.ctx.out);
        let cluster = match works().find_map(|work| work.cluster.clone()) {
            Some(cluster) => Some(cluster),
            None => works().find_map(|work| work.ticket.as_deref()).map(of_ticket).transpose()?.flatten(),
        };
        let mine = row.and_then(|row| row.work.iter().find(|work| work.slot.as_deref() == slot).or(row.work.first()));
        let known = |value: Option<String>, unknown: &str| value.filter(|value| !value.is_empty()).unwrap_or_else(|| unknown.to_string());
        Ok(Fill {
            row,
            // 프로젝트의 세션에는 task 가 없어 슬롯을 빌린 task 다.
            task: known(row.map(|row| row.task.clone()).filter(|task| !task.is_empty()).or(lease.map(|lease| lease.session.clone())).or(only_task), "<task>"),
            slot: known(slot.map(str::to_string), "<슬롯>"),
            repo: match repo {
                Guarded::Shared(name) => name.clone(),
                _ => known(lease.map(|lease| lease.repo.clone()).or(named.map(|(repo, _)| repo.to_string())), "<저장소>"),
            },
            number: known(named.map(|(_, number)| number.to_string()), "<번호>"),
            cluster: known(cluster, "<묶음>"),
            ticket: known(mine.and_then(|work| work.ticket.clone()), "<티켓>"),
        })
    }

    fn call_values(&self, fill: &Fill, folder: &Path, parsed: &ParsedGit, hand: HandGit) -> Result<GitCall, EngineError> {
        let operands = git_arguments(&parsed.args, "", &[], None);
        let paths: Vec<&String> = operands.operands.iter().chain(operands.paths.iter().flatten()).collect();
        let file = match paths.as_slice() {
            [only] if hand.instead == Instead::Remove && !only.contains(['*', '?', '[', '$', '`']) => Some(folder.join(only)),
            _ => None,
        };
        let mut protected = None;
        if hand.instead == Instead::Push {
            let names = crate::areas_store::repo_protected(&self.ctx.home, &fill.repo)?;
            let branch = |refspec: &str| refspec.rsplit(':').next().unwrap_or_default().trim_start_matches("refs/heads/").to_string();
            protected = operands.operands.iter().skip(1).map(|refspec| branch(refspec)).find(|branch| names.contains(branch));
        }
        let words: Vec<&str> = file.iter().filter_map(|file| file.to_str()).collect();
        Ok(GitCall {
            shown: shown(parsed),
            lost: hand.lost,
            protected,
            ticket_file: file.as_ref().map(|file| scope_relpath(&tickets_dir(&self.ctx.home), file)).transpose()?.flatten().is_some(),
            file: if words.is_empty() { "<파일>".to_string() } else { shlex_join(&words) },
        })
    }

    /// 대신할 명령을 보이는 거절 글.
    fn instead_text(&self, repo: &Guarded, folder: &Path, parsed: &ParsedGit, hand: HandGit, row: Option<&SessionRow>) -> Result<String, EngineError> {
        let fill = self.fill(repo, row)?;
        let call = self.call_values(&fill, folder, parsed, hand)?;
        let lines = match (hand.instead, repo) {
            (Instead::Nothing(name), _) => Err(name),
            (instead, Guarded::Home | Guarded::Board) => fill.home_lines(instead, &call),
            (instead, Guarded::Slot(_) | Guarded::Shared(_)) => Ok(fill.slot_lines(instead, &call)),
        };
        let lines = match lines {
            Ok(lines) => lines,
            Err(name) => return Ok(format!("{HEAD} 대신할 명령이 없다: {name}")),
        };
        let mut texts: Vec<String> = Vec::new();
        if row.is_none() && self.site.main_thread {
            texts.push(format!("pm bootstrap --task {}", fill.task));
        }
        for line in lines {
            let text = match line {
                Line::Run(text) => self.allowed(row, text),
                Line::Say(text) => text,
            };
            if !texts.contains(&text) {
                texts.push(text);
            }
        }
        Ok(format!("{HEAD} 대신:\n  {}", texts.join("\n  ")))
    }

    /// 이 세션이 부를 수 있는 명령이면 그대로, 아니면 PM 에게 부탁하는 줄.
    fn allowed(&self, row: Option<&SessionRow>, command: String) -> String {
        let words = shlex_split(&command).unwrap_or_default();
        match row {
            Some(row) if command_refusal(row, words.get(1..).unwrap_or_default()).is_some() => ASK_PM.to_string(),
            _ => command,
        }
    }

    /// 저장소의 `ask` 칸에 적은 명령과 판을 내는 명령을 바로 부르면 거절이다. `pm release run` 으로 부른 것은 그 명령이 확인한다.
    pub(crate) fn judge_asks(&self, runs: &[Vec<String>], row: Option<&SessionRow>) -> Result<Vec<Judgment>, EngineError> {
        let os = self.site.os;
        let candidates: Vec<&Vec<String>> = runs.iter().filter(|run| command_name(&run[0], os) != ENGINE_COMMAND_NAME && !only_shows(&run[0], os)).collect();
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let home = &self.ctx.home;
        let here = match scope_relpath(&work_dir(home), &self.directory)?.as_deref().and_then(|rel| rel.split('/').next()) {
            None | Some(".") => None,
            Some(name) => name.rsplit_once('_').map(|(repo, _)| repo.to_string()),
        };
        // 읽기만 하는 git 은 칸을 읽지 못해도 지나간다.
        let reads = |run: &&Vec<String>| parse_git_argv(run, os).is_some_and(|parsed| command_name(&run[0], os) == GIT_WORD && parsed.hands(os).is_empty());
        let only_reads = candidates.iter().all(reads);
        let repos = match registered_repo_names(home) {
            Err(_) if only_reads => return Ok(Vec::new()),
            repos => repos?,
        };
        let mut denies = Vec::new();
        for repo in repos.iter().filter(|repo| here.as_ref().is_none_or(|here| here == *repo)) {
            let cell = repo_ask(home, repo)?.unwrap_or_default();
            let rules = match parse_ask(&cell) {
                Ok(rules) => rules,
                Err(_) if only_reads => continue,
                Err(why) => {
                    let line = self.allowed(row, format!("pm config verify {repo} --ask '<명령>'"));
                    let reason = format!("{repo} 의 `ask` 칸이 틀려 사용자의 확인이 필요한 명령인지 알 수 없다. {why}\n칸을 고친 뒤 다시 한다. 적을 것이 없으면 `none` 이다:\n  {line}");
                    denies.push(Judgment { verdict: Verdict::Deny, case: Some(GuardCase::Ask), reason });
                    continue;
                }
            };
            let release = repo_release(home, repo)?;
            for run in candidates.iter().filter(|run| command_asks(&rules, release.as_deref(), run, os)) {
                let command = shlex_join(&run.iter().map(String::as_str).collect::<Vec<_>>());
                let line = self.allowed(row, format!("pm release run --repo {repo} -- {command}"));
                let reason = format!("`{command}` 은 사용자의 확인이 필요한 명령이다. 대신:\n  {line}");
                denies.push(Judgment { verdict: Verdict::Deny, case: Some(GuardCase::Ask), reason });
            }
        }
        Ok(denies)
    }
}

/// 전역 옵션을 걷은 명령 글.
fn shown(parsed: &ParsedGit) -> String {
    let words: Vec<&str> = [GIT_WORD, &parsed.subcommand].into_iter().chain(parsed.args.iter().map(String::as_str)).collect();
    shlex_join(&words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').filter(|word| !word.is_empty()).map(str::to_string).collect()
    }

    /// 전역 옵션과 `-C`.
    #[test]
    fn git_argv_parsing_skips_global_options() {
        let parsed = parse_git_argv(&words("git -C a -C $B -c alias.x=y --no-pager reset --hard"), Os::Other).unwrap();
        assert_eq!((parsed.targets, parsed.subcommand.as_str(), parsed.args, parsed.certain), (words("a $B"), "reset", words("--hard"), true));
        for text in ["git --git-dir=/x status", "git --work-tree /x status"] {
            assert!(!parse_git_argv(&words(text), Os::Other).unwrap().certain, "{text}");
        }
        assert!(parse_git_argv(&words("git --namespace=n status"), Os::Other).unwrap().certain);
        let parsed = parse_git_argv(&words("git -C"), Os::Other).unwrap();
        assert_eq!((parsed.subcommand.as_str(), parsed.targets.len()), ("", 0));
        assert_eq!(parse_git_argv(&words("git -- branch -D x"), Os::Other).unwrap().subcommand, "branch");
        assert!(parse_git_argv(&words("echo hi"), Os::Other).is_none());
        assert_eq!(parse_git_argv(&words("GIT.EXE reset --hard"), Os::Other).unwrap().subcommand, "reset");
        let hands = |text: &str| parse_git_argv(&words(text), Os::Other).unwrap().hands(Os::Other);
        assert!(hands("git submodule foreach git status").is_empty());
        assert_eq!(hands("git submodule foreach 'git reset --hard'").len(), 1);
    }

    /// 간접 글의 git 호출 두 꼴과 되돌릴 수 없는 꼴 고르기.
    #[test]
    fn indirect_git_calls_are_found() {
        assert_eq!(indirect_git_calls("cd x && git reset --hard; git status"), [words("git reset --hard"), words("git status")]);
        assert_eq!(indirect_git_calls("legit x git\tbranch -D 'main'"), [words("git branch -D")]);
        assert_eq!(indirect_git_calls("github"), [words("git")]);
        assert_eq!(indirect_git_list_calls("subprocess.run(['git', 'branch', '-D', 'main'])"), [words("git branch -D main")]);
        assert_eq!(indirect_git_list_calls(r#"("git", ["reset", "--hard"])"#), [words("git reset --hard")]);
        assert_eq!(indirect_git_list_calls(r#"'git', "x'"#), [words("git")]);
        assert_eq!(quoted_literals(r#"'a', "b", 'c""#), ["a", "b"]);
        let argvs = indirect_lost_git("import subprocess; subprocess.run(['git', 'branch', '-D', 'main']); git status", Os::Other);
        assert_eq!(argvs, [words("git branch -D main")]);
        assert!(indirect_lost_git("git log; git stash list; git commit -m x", Os::Other).is_empty());
    }
}
