//! 하다 만 재배치와 합침 — 알아보기, 이어 끝내기, 되돌리기, 충돌을 푸는 세션 찾기 (ADR-0117).
//!
//! 상태는 git 폴더에만 있어 세션이나 `pm` 이 죽어도 이어진다. 재배치는 멈춘 커밋(`REBASES`)이 있을 때만 잇는다. git 이 강제로 끊긴
//! 재배치를 이으면 옮기던 커밋이 말없이 빠질 수 있어 되돌리기만 한다. `REBASE_HEAD` 는 재배치가 끝난 뒤에도 남으므로 보지 않는다.

use crate::ctx::Ctx;
use crate::finish_git::current_branch;
use crate::fs::{exists, is_absent, read_text, FsError};
use crate::git::{GitOutput, GitRunner, RealGit, BOARD_GIT_TIMEOUT};
use crate::record_push::Git;
use crate::session_board::{open_work, records_of, TicketFacts};
use crate::paths::git_dir_from_files;
use crate::pool_store::{edit_records, Records};
use crate::session_commit::{git_ok, slot_changes, split_changes, SlotChange, UNTRACKED};
use crate::submitted_commits::{adds_own_content, cluster_submitted, loose_commits, LooseCommit, Submitted};
use crate::ticket_store::all_clusters_strict;
use crate::cluster_store::{cluster_live_members, BRANCH_KEY};
use crate::submodule_git::resync_submodules_selective;
use crate::worktree_git::{positional, received, SlotGit};
use pm_core::board_git_rules::parse_porcelain_z;
use pm_core::exit::{EngineError, PmError};
use pm_core::regression_rules::short;
use pm_core::session_rules::{submit_records, PM_NAME, REBASED_KEY};
use pm_core::worktree_records::SessionRow;
use pm_pycompat::pyjson::JValue;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

/// 편집기를 열지 않는다. 사용자의 환경 변수보다 먼저 쓰인다.
const NO_EDITOR: [(&str, &str); 1] = [("GIT_EDITOR", "true")];
const POINTER_MODE: &str = "160000";
/// 줄 머리에 남은 git 의 충돌 표시. 가운데의 `=======` 는 문서의 제목 밑줄로도 쓰여 보지 않는다.
const CONFLICT_MARKS: [&[u8]; 2] = [b"<<<<<<< ", b">>>>>>> "];

/// 하다 만 재배치의 폴더와 그 안의 멈춘 커밋. git 2.25 의 기본과 `rebase.backend=apply` 는 뒤의 것이다. `git am` 도 그 폴더를 쓰지만 `HEAD_NAME` 이 없다.
pub(crate) const REBASES: [(&str, &str); 2] = [("rebase-merge", "stopped-sha"), ("rebase-apply", "original-commit")];
/// 재배치가 끝나면 돌아갈 브랜치 ref.
pub(crate) const HEAD_NAME: &str = "head-name";
/// 합치는 중인 커밋.
const MERGE_HEAD: &str = "MERGE_HEAD";

/// 이어 끝낼 수 있는 하다 만 상태. 재배치(`REBASES`)와 합침(`MERGE_HEAD`)뿐이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Halted {
    pub merge: bool,
    /// 끝나면 돌아갈 브랜치.
    pub branch: Option<String>,
    /// 멈춘 커밋. 재배치인데 None 이면 강제로 끊긴 것이라 되돌리기만 된다.
    pub commit: Option<String>,
    /// 재배치의 새 바탕. 합침이면 합치는 쪽의 끝이다.
    pub onto: Option<String>,
    /// 시작하기 전의 브랜치 끝.
    pub from: Option<String>,
    pub unmerged: Vec<String>,
}

impl Halted {
    pub fn what(&self) -> &'static str {
        if self.merge { "합침" } else { "재배치" }
    }

    /// 강제로 끊겨 이을 수 없는가.
    pub fn broken(&self) -> bool {
        !self.merge && self.commit.is_none()
    }
}

fn git_file(git: &dyn GitRunner, tree: &Path, name: &str) -> Result<PathBuf, EngineError> {
    Ok(tree.join(git_ok(git, tree, &["rev-parse", "--git-path", name])?.trim_end_matches(['\r', '\n'])))
}

/// git 폴더 안의 여러 자리를 한 번에 묻는다. 실패하거나 줄 수가 이름 수와 다르면 하나씩 다시 묻는다.
pub(crate) fn git_files(git: &dyn GitRunner, tree: &Path, names: &[&str]) -> Result<Vec<PathBuf>, EngineError> {
    let args: Vec<&str> = std::iter::once("rev-parse").chain(names.iter().flat_map(|name| ["--git-path", name])).collect();
    let output = git.run(tree, &args, &[], Some(BOARD_GIT_TIMEOUT))?;
    let places: Vec<PathBuf> = output.stdout.lines().map(|line| tree.join(line)).collect();
    if output.code == 0 && places.len() == names.len() {
        return Ok(places);
    }
    names.iter().map(|name| git_file(git, tree, name)).collect()
}

/// git 폴더의 파일 한 줄. 없거나 비었으면 None 이다.
fn line_of(git: &SlotGit, name: &str) -> Result<Option<String>, EngineError> {
    line_in(&git_file(git.runner, &git.cwd, name)?)
}

fn line_in(path: &Path) -> Result<Option<String>, EngineError> {
    match read_text(path) {
        Ok(text) => Ok(Some(text.trim().to_string()).filter(|text| !text.is_empty())),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// 하다 만 재배치나 합침의 표시가 하나도 없는가. git 을 부르지 않는다. git 폴더를 풀지 못하면 거짓이라, 부르는 쪽이 `halted` 로 본다.
pub fn no_marks(tree: &Path) -> Result<bool, EngineError> {
    let Some(git_dir) = git_dir_from_files(tree)? else { return Ok(false) };
    for mark in [REBASES[0].0, REBASES[1].0, MERGE_HEAD] {
        if exists(&git_dir.join(mark))? {
            return Ok(false);
        }
    }
    exists(&git_dir).map_err(EngineError::from)
}

pub fn halted(git: &SlotGit) -> Result<Option<Halted>, PmError> {
    git.runner.forget_remembered();
    let unmerged = || -> Result<Vec<String>, EngineError> {
        let out = git_ok(git.runner, &git.cwd, &["diff", "--name-only", "--diff-filter=U", "-z"])?;
        Ok(out.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect())
    };
    let heads = REBASES.map(|(folder, _)| format!("{folder}/{HEAD_NAME}"));
    let places = git_files(git.runner, &git.cwd, &[&heads[0], &heads[1], REBASES[0].0, MERGE_HEAD])?;
    for (at, (folder, stopped)) in REBASES.into_iter().enumerate() {
        let head = line_in(&places[at])?;
        // 강제로 끊긴 재배치는 `rebase-merge` 만 남기기도 한다.
        if head.is_none() && !(at == 0 && exists(&places[2]).map_err(EngineError::from)?) {
            continue;
        }
        // git 2.25 는 멈춘 커밋을 줄여 적는다.
        let commit = line_of(git, &format!("{folder}/{stopped}"))?.map(|sha| git_ok(git.runner, &git.cwd, &["rev-parse", "--verify", &format!("{sha}^{{commit}}")])).transpose()?;
        return Ok(Some(Halted {
            merge: false,
            branch: head.and_then(|name| name.strip_prefix("refs/heads/").map(str::to_string)),
            commit: commit.map(|sha| sha.trim().to_string()),
            onto: line_of(git, &format!("{folder}/onto"))?,
            from: line_of(git, &format!("{folder}/orig-head"))?,
            unmerged: unmerged()?,
        }));
    }
    let Some(commit) = line_in(&places[3])? else { return Ok(None) };
    Ok(Some(Halted { merge: true, branch: current_branch(git.runner, &git.cwd).map_err(EngineError::from)?, commit: Some(commit.clone()), onto: Some(commit), from: Some(git_ok(git.runner, &git.cwd, &["rev-parse", "HEAD"])?.trim().to_string()), unmerged: unmerged()? }))
}

/// 재배치나 합침을 돌린 끝.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rebased {
    Done,
    Halted(Halted),
    Refused(String),
    /// 도는 동안 Ctrl+C 로 끊겨 시작하기 전으로 되돌렸다.
    Interrupted,
}

fn ended(git: &SlotGit, output: GitOutput) -> Result<Rebased, PmError> {
    git.runner.forget_remembered();
    match halted(git)? {
        Some(halted) => Ok(Rebased::Halted(halted)),
        None if output.code == 0 => Ok(Rebased::Done),
        None => Ok(Rebased::Refused(received(&output).trim().to_string())),
    }
}

/// 옮길 범위에 스스로 더한 내용이 있는 합친 커밋이 있어 재배치할 수 없는가. 재배치는 합친 커밋을 버리므로 거기에만 든 고침이 사라진다.
pub fn must_merge(ctx: &Ctx, git: &SlotGit, onto: &str) -> Result<bool, PmError> {
    for merge in git_ok(git.runner, &git.cwd, &["rev-list", "--merges", "HEAD", &format!("^{onto}"), "--"])?.lines() {
        if adds_own_content(ctx, &git.cwd, merge)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 지금 브랜치를 `onto` 위로 옮긴다. 재배치할 수 없으면(`must_merge`) `onto` 를 한 번 합친다. 충돌이면 그대로 둔다. 사용자의 설정에 따라 다른 자리에
/// 멈추거나 다른 브랜치를 옮기지 않게 한다.
pub fn rebase_onto(ctx: &Ctx, git: &SlotGit, onto: &str, interrupted: &dyn Fn() -> bool) -> Result<Rebased, PmError> {
    positional(onto, "재배치의 바탕")?;
    let args: &[&str] = if must_merge(ctx, git, onto)? {
        &["-c", "merge.autoStash=false", "merge", "--no-ff", "--no-squash", "--commit", "--no-edit", onto]
    } else {
        &["-c", "rebase.autoSquash=false", "-c", "rebase.updateRefs=false", "-c", "rebase.autoStash=false", "rebase", "--merge", onto]
    };
    // 커밋이 많으면 오래 걸리므로 시간 제한을 두지 않는다.
    let output = git.runner.run(&git.cwd, args, &NO_EDITOR, None).map_err(EngineError::from)?;
    if output.code != 0 && interrupted() {
        git.runner.forget_remembered();
        return Ok(match call_off(ctx, git)? {
            CalledOff::Locked(lock) => Rebased::Refused(format!("Ctrl+C 로 끊긴 재배치를 되돌리지 못했다. git 이 남긴 잠금 파일이 있다: {}", crate::paths::display(&lock))),
            CalledOff::Refused(text) => Rebased::Refused(text),
            CalledOff::Nothing | CalledOff::Done { .. } => Rebased::Interrupted,
        });
    }
    ended(git, output)
}

/// 풀린 파일을 index 에 넣고 편집기 없이 `--continue`. 재배치와 합침이 같다. 충돌도 없이 멈춰 있으면 git 이 거절한 것이다(커밋 훅, 서명).
pub fn go_on(git: &SlotGit, merge: bool, files: &[String]) -> Result<Rebased, PmError> {
    if !files.is_empty() {
        let mut args = vec!["--literal-pathspecs", "add", "-A", "--"];
        args.extend(files.iter().map(String::as_str));
        git_ok(git.runner, &git.cwd, &args)?;
    }
    let args = [if merge { "merge" } else { "rebase" }, "--continue"];
    let output = git.runner.run(&git.cwd, &args, &NO_EDITOR, None).map_err(EngineError::from)?;
    let text = received(&output).trim().to_string();
    Ok(match ended(git, output)? {
        Rebased::Halted(found) if found.unmerged.is_empty() => Rebased::Refused(text),
        other => other,
    })
}

/// 되돌린 끝.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalledOff {
    Nothing,
    /// 브랜치의 끝과 추적하는 파일이 시작하기 전과 같다. 새로 만든 파일은 남는다.
    Done { left: Vec<String> },
    /// `index.lock` 이 남았다. 다른 git 이 도는 중인지 엔진이 알 수 없어 지우지 않는다.
    Locked(PathBuf),
    Refused(String),
}

pub fn call_off(ctx: &Ctx, git: &SlotGit) -> Result<CalledOff, PmError> {
    let Some(found) = halted(git)? else { return Ok(CalledOff::Nothing) };
    let lock = git_file(git.runner, &git.cwd, "index.lock")?;
    if exists(&lock).map_err(EngineError::from)? {
        return Ok(CalledOff::Locked(lock));
    }
    let args = [if found.merge { "merge" } else { "rebase" }, "--abort"];
    let output = git.runner.run(&git.cwd, &args, &NO_EDITOR, None).map_err(EngineError::from)?;
    git.runner.forget_remembered();
    if output.code != 0 {
        return Ok(CalledOff::Refused(received(&output).trim().to_string()));
    }
    resync_submodules_selective(ctx, git)?;
    if let Some(slot) = records_of(ctx)?.lease_at(&ctx.home, &git.cwd)?.map(|lease| lease.slot.clone()) {
        set_solving(ctx, &slot, None)?;
    }
    let status = ["status", "--porcelain", "-z", "--untracked-files=all"];
    let left = parse_porcelain_z(&git_ok(git.runner, &git.cwd, &status)?).into_iter().filter(|(code, _)| code == UNTRACKED).map(|(_, path)| path).collect();
    Ok(CalledOff::Done { left })
}

/// 충돌 표시가 남은 첫 줄의 번호. 없는 파일이면 None 이다.
pub fn marked_line(git: &SlotGit, path: &str) -> Result<Option<usize>, EngineError> {
    let file = git.cwd.join(path);
    if !crate::fs::is_file(&file)? {
        return Ok(None);
    }
    let bytes = crate::fs::read_bytes(&file)?;
    Ok(bytes.split(|byte| *byte == b'\n').position(|line| CONFLICT_MARKS.iter().any(|mark| line.starts_with(mark))).map(|index| index + 1))
}

/// 풀리지 않은 것 가운데 안쪽 저장소가 가리키는 커밋. 엔진이 풀지 못한다.
pub fn unmerged_pointers(git: &SlotGit) -> Result<Vec<String>, EngineError> {
    let out = git_ok(git.runner, &git.cwd, &["ls-files", "--unmerged", "-z"])?;
    let mut found: Vec<String> = out.split('\0').filter(|line| line.starts_with(POINTER_MODE)).filter_map(|line| line.split_once('\t')).map(|(_, path)| path.to_string()).collect();
    found.dedup();
    Ok(found)
}

// ── 충돌 글 ───────────────────────────────────────────────────────────────

/// 멈춘 커밋을 낸 (티켓, 세션). 살아 있는 티켓의 제출 기록과 열린 일에서 번호로, 앞의 재배치로 번호가 바뀌었으면 변경 내용의 값으로 찾는다.
pub fn author_of(ctx: &Ctx, git: &SlotGit, tickets: &[String], commit: &str) -> Result<Option<(String, String)>, PmError> {
    let mut known: Vec<(String, String, String, String)> = Vec::new();
    for id in tickets {
        let Ok(ticket) = TicketFacts::load(ctx, id)? else { continue };
        for record in ticket.rounds.iter().map(|round| round.text.as_str()).chain([ticket.text.as_str()]).flat_map(submit_records) {
            known.extend(record.commits.iter().map(|(sha, patch)| (sha.clone(), patch.clone(), id.clone(), record.by.clone())));
        }
    }
    let records = records_of(ctx)?;
    for task in records.tasks.iter() {
        for (row, work) in open_work(&records, &task.name) {
            let Some(ticket) = work.ticket.as_ref().filter(|ticket| tickets.contains(ticket)) else { continue };
            known.extend(work.commits.iter().map(|made| (made.sha.clone(), made.patch.clone(), ticket.clone(), row.name.clone())));
        }
    }
    let of = |found: Option<&(String, String, String, String)>| found.map(|(_, _, ticket, by)| (ticket.clone(), by.clone()));
    if let Some(found) = of(known.iter().find(|(sha, ..)| sha == commit)) {
        return Ok(Some(found));
    }
    let patch = RealGit::new(ctx.env)?.patch_id(&git.cwd, commit)?;
    Ok(of(known.iter().find(|(_, known, ..)| !patch.is_empty() && *known == patch)))
}

/// 그 브랜치를 쓰는 열린 묶음과 산 티켓들. 없으면 비어 있다.
pub fn cluster_on(ctx: &Ctx, branch: Option<&str>) -> Result<Option<(String, Vec<String>)>, PmError> {
    let Some(branch) = branch else { return Ok(None) };
    let clusters = all_clusters_strict(&ctx.home, ctx.out)?.map_err(|problem| PmError::Reject(format!("멈춤: {problem}")))?;
    let on = |record: &Value| record.get(BRANCH_KEY).and_then(Value::as_str) == Some(branch) && record.get("status").and_then(Value::as_str) != Some("closed");
    let Some(id) = clusters.iter().filter(|record| on(record)).find_map(|record| record.get("id").and_then(Value::as_str)) else { return Ok(None) };
    Ok(Some((id.to_string(), cluster_live_members(&ctx.home, id, ctx.out)?)))
}

/// 충돌한 파일마다 한 줄과, 멈춘 커밋을 낸 (티켓, 세션).
fn conflicts(ctx: &Ctx, git: &SlotGit, found: &Halted) -> Result<(String, Option<(String, String)>, Vec<String>), PmError> {
    let tickets = cluster_on(ctx, found.branch.as_deref())?.map(|(_, tickets)| tickets).unwrap_or_default();
    let commit = found.commit.as_deref().unwrap_or_default();
    let author = if found.merge { None } else { author_of(ctx, git, &tickets, commit)? };
    let shown = match &author {
        Some((ticket, by)) => format!("   ({ticket}, {by})"),
        None if found.merge => String::new(),
        None => format!("   (제출을 거치지 않은 커밋 {})", short(commit)),
    };
    Ok((found.unmerged.iter().map(|path| format!("\n  {path}{shown}")).collect(), author, tickets))
}

/// 충돌한 파일들의 줄과 PM 이 푸는 길. `slot` 은 `work/<저장소>_<N>` 이다.
pub fn halted_text(ctx: &Ctx, git: &SlotGit, slot: &str, found: &Halted) -> Result<String, PmError> {
    let undo = format!("되돌리기: `pm worktree rebase {slot} --abort`");
    if found.broken() {
        return Ok(format!("{slot} 의 재배치가 강제로 끊겨 이을 수 없다. 이으면 커밋이 말없이 빠질 수 있다.\n{undo}"));
    }
    let (files, author, tickets) = conflicts(ctx, git, found)?;
    let head = if found.unmerged.is_empty() { format!("{slot} 에 하다 만 {}이 있다. 풀리지 않은 파일은 없다.", found.what()) } else { format!("{} 충돌. 통합 브랜치의 새 변경과 겹친다.{files}", found.what()) };
    let order = format!("'{} 충돌을 푼다.'", found.what());
    let solve = match (&author, tickets.first()) {
        (Some((ticket, by)), _) if by != PM_NAME => format!("맡기기: `pm session assign {by} {ticket} {order}`"),
        (Some((ticket, _)), _) => format!("풀기: 그 파일들을 고치고 `pm session submit {ticket}`"),
        (None, Some(ticket)) => format!("맡기기: `pm session assign developer {ticket} {order}`. PM 이 풀면 고친 뒤 `pm session submit {ticket}`"),
        (None, None) => "풀기: 그 파일들을 고치고 `pm session submit`".to_string(),
    };
    Ok(format!("{head}\n{solve}\n{undo}"))
}

// ── 이어 끝내기 (submit) ───────────────────────────────────────────────────

/// 슬롯의 대여 줄에서 이어 끝내는 재배치를 적는 칸. 세션이 바뀌어도 이어진다.
const SOLVING_KEY: &str = "solving";
const ONTO_KEY: &str = "onto";
const FROM_KEY: &str = "from";
const LOOSE_KEY: &str = "loose";

/// 이어 끝내는 재배치. 제출이 끝나거나 되돌리면 지운다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Solving {
    /// 푼 파일들. 제출 기록에 남는다.
    pub files: Vec<String>,
    /// 재배치의 새 바탕.
    pub onto: String,
    /// 시작하기 전의 브랜치 끝.
    pub from: String,
    /// 시작하기 전에도 제출을 거치지 않았던 커밋들. 재배치해도 그대로인 지은이, 시각, 제목이다.
    pub loose: Vec<String>,
}

fn same_after_rebase(commit: &LooseCommit) -> String {
    format!("{} {} {}", commit.author, commit.at, commit.subject)
}

fn text_list(items: &[String]) -> JValue {
    JValue::Arr(items.iter().map(|item| JValue::Str(item.clone())).collect())
}

pub fn solving(records: &Records, slot: &str) -> Option<Solving> {
    let row = records.lease(slot)?.extra.iter().find(|(key, _)| key == SOLVING_KEY).map(|(_, value)| value)?;
    let texts = |key: &str| match row.get(key) {
        Some(JValue::Arr(items)) => items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    };
    Some(Solving { files: texts(REBASED_KEY), onto: row.get(ONTO_KEY)?.as_str()?.to_string(), from: row.get(FROM_KEY)?.as_str()?.to_string(), loose: texts(LOOSE_KEY) })
}

/// 적거나(`Some`) 지운다.
pub fn set_solving(ctx: &Ctx, slot: &str, solving: Option<&Solving>) -> Result<(), PmError> {
    edit_records(&ctx.home, |records| {
        for lease in records.leases.iter_mut().filter(|lease| lease.slot == slot) {
            lease.extra.retain(|(key, _)| key != SOLVING_KEY);
            if let Some(solving) = solving {
                let pairs = [(REBASED_KEY, text_list(&solving.files)), (ONTO_KEY, JValue::Str(solving.onto.clone())), (FROM_KEY, JValue::Str(solving.from.clone())), (LOOSE_KEY, text_list(&solving.loose))];
                lease.extra.push((SOLVING_KEY.into(), JValue::Obj(pairs.map(|(key, value)| (key.to_string(), value)).to_vec())));
            }
        }
        Ok(())
    })
}

/// 재배치를 이으려는 제출.
pub struct Solver<'a> {
    pub slot: &'a str,
    pub row: &'a SessionRow,
    /// 그 슬롯에 맡은 일이 있는 세션이 자기뿐인가.
    pub alone: bool,
    pub add: &'a [String],
    pub leave: &'a [String],
}

/// 이어 간 끝.
#[derive(Debug, PartialEq, Eq)]
pub enum Resumed {
    /// 하다 만 것이 없다.
    Nothing,
    Done,
    /// 다음 커밋도 충돌한다. 파일들의 줄과 멈춘 것이다.
    Next(String, Halted),
    /// 잇지 못했다. 까닭이다. 아무것도 바꾸지 않았다.
    Stuck(String),
}

/// 제출한 커밋들 — 티켓의 기록과 이 슬롯의 열린 일에 적힌 것.
fn known_commits(ctx: &Ctx, slot: &str, cluster: Option<&str>) -> Result<Submitted, PmError> {
    let mut known = match cluster {
        Some(cluster) => cluster_submitted(ctx, cluster)?.map_err(|problem| PmError::Reject(format!("멈춤: {problem}")))?,
        None => Submitted::default(),
    };
    let records = records_of(ctx)?;
    let works = records.sessions.iter().flat_map(|row| &row.work).filter(|work| work.slot.as_deref() == Some(slot));
    known.extend(works.flat_map(|work| &work.commits).map(|commit| (commit.sha.clone(), commit.patch.clone())));
    Ok(known)
}

/// 사용자가 터미널에서 되돌린 재배치의 기록을 지운다. 끝난 재배치면 그 바탕이 지금 브랜치에 들어 있다.
fn forget_called_off(ctx: &Ctx, git: &SlotGit, slot: &str) -> Result<(), PmError> {
    let Some(state) = solving(&records_of(ctx)?, slot) else { return Ok(()) };
    if !(Git { runner: git.runner, root: &git.cwd }).contains("HEAD", &state.onto)? {
        set_solving(ctx, slot, None)?;
    }
    Ok(())
}

/// 하다 만 재배치나 합침을 이 세션이 푼 파일로 이어 끝낸다. 부르는 쪽이 슬롯 잠금을 쥔다.
pub fn resume(ctx: &Ctx, git: &SlotGit, solver: &Solver) -> Result<Resumed, PmError> {
    let Some(found) = halted(git)? else {
        forget_called_off(ctx, git, solver.slot)?;
        return Ok(Resumed::Nothing);
    };
    let stuck = |text: String| Ok(Resumed::Stuck(text));
    if found.broken() {
        return stuck(format!("{} 의 재배치가 강제로 끊겨 이을 수 없다. 이으면 커밋이 말없이 빠질 수 있다.", solver.slot));
    }
    let pointers = unmerged_pointers(git)?;
    if !pointers.is_empty() {
        return stuck(format!("안쪽 저장소가 가리키는 커밋이 충돌했다: {}. 엔진이 풀지 못한다. 사용자가 터미널에서 풀거나 되돌린다", pointers.join(", ")));
    }
    let records = records_of(ctx)?;
    let editing = records.lease(solver.slot).map(|lease| lease.editing.clone()).unwrap_or_default();
    let marked = |path: &String| editing.iter().any(|(known, id)| known == path && *id == solver.row.id);
    let added = |path: &String| solver.add.contains(path);
    let left: Vec<&String> = found.unmerged.iter().filter(|path| !marked(path) && !added(path)).collect();
    if !left.is_empty() {
        let (files, ..) = conflicts(ctx, git, &found)?;
        let options: String = left.iter().map(|path| format!(" --add {path}")).collect();
        return stuck(format!("{} 충돌을 풀지 않았다.{files}\n충돌 표시를 고친 뒤 다시 부른다. 고칠 것이 없거나 셸로 고쳤으면 `--add` 로 적는다:{options}", found.what()));
    }
    for path in found.unmerged.iter().filter(|path| !added(path)) {
        if let Some(line) = marked_line(git, path)? {
            return stuck(format!("충돌 표시가 남았다: {path} {line}행. 고친 뒤 같은 명령을 부른다"));
        }
    }
    // 둘째 글자가 빈칸이면 git 이 이미 합친 것이다.
    let rest: Vec<SlotChange> = slot_changes(ctx.git, &git.cwd)?.into_iter().filter(|change| !change.code.ends_with(' ') && !found.unmerged.contains(&change.path)).collect();
    let known = |paths: &[String]| -> Vec<String> { paths.iter().filter(|path| !found.unmerged.contains(path)).cloned().collect() };
    let split = match split_changes(&rest, &editing, solver.row.id, solver.alone, &known(solver.add), &known(solver.leave)) {
        Ok(split) => split,
        Err(problems) => return stuck(problems.join("\n")),
    };
    // 이미 추적하는 파일의 변경이 남으면 git 이 잇지 않는다.
    let blocking: Vec<&str> = rest.iter().filter(|change| change.code != UNTRACKED && !split.mine.contains(&change.path)).map(|change| change.path.as_str()).collect();
    if !blocking.is_empty() {
        return stuck(format!("이 세션의 것이 아닌 변경이 있어 이을 수 없다: {}. 자기가 바꿨으면 `--add` 로 적고, 아니면 고친 세션이 되돌린다", blocking.join(", ")));
    }
    let cluster = cluster_on(ctx, found.branch.as_deref())?.map(|(cluster, _)| cluster);
    let (Some(onto), Some(from)) = (&found.onto, &found.from) else { return stuck("재배치의 바탕을 읽지 못했다".into()) };
    // 적힌 것이 다른 재배치의 것이면 처음부터 다시 적는다.
    let mut state = match solving(&records, solver.slot).filter(|state| state.onto == *onto && state.from == *from) {
        Some(state) => state,
        None => {
            let loose = loose_commits(ctx, &git.cwd, onto, from, &known_commits(ctx, solver.slot, cluster.as_deref())?)?;
            Solving { files: Vec::new(), onto: onto.clone(), from: from.clone(), loose: loose.iter().map(same_after_rebase).collect() }
        }
    };
    let files: Vec<String> = found.unmerged.iter().chain(&split.mine).cloned().collect();
    state.files.extend(files.iter().filter(|path| !state.files.contains(path)).cloned().collect::<Vec<_>>());
    // 잇다가 죽어도 무엇을 풀었는지 남게 먼저 적는다.
    set_solving(ctx, solver.slot, Some(&state))?;
    match go_on(git, found.merge, &files)? {
        Rebased::Done => {
            clear_solved_marks(ctx, solver, &files)?;
            Ok(Resumed::Done)
        }
        Rebased::Halted(next) => {
            clear_solved_marks(ctx, solver, &files)?;
            Ok(Resumed::Next(conflicts(ctx, git, &next)?.0, next))
        }
        Rebased::Refused(text) => stuck(format!("git 이 {}을 잇지 못했다.\n{text}", found.what())),
        Rebased::Interrupted => unreachable!("이어 가기는 끊김을 보지 않는다"),
    }
}

/// 커밋에 든 파일의 표시를 지운다. 두면 다음 커밋이 같은 파일에서 충돌할 때 푼 것으로 보인다.
fn clear_solved_marks(ctx: &Ctx, solver: &Solver, files: &[String]) -> Result<(), PmError> {
    edit_records(&ctx.home, |records| {
        for lease in records.leases.iter_mut().filter(|lease| lease.slot == solver.slot) {
            lease.editing.retain(|(path, id)| *id != solver.row.id || !files.contains(path));
        }
        Ok(())
    })
}

/// 이어 끝낸 뒤 새로 생긴 커밋들. 앞에도 제출을 거치지 않았던 커밋은 뺀다. 그것은 종결과 리뷰가 그대로 보여야 한다.
pub fn solved_commits(ctx: &Ctx, git: &SlotGit, slot: &str, state: &Solving) -> Result<Vec<LooseCommit>, PmError> {
    let branch = current_branch(git.runner, &git.cwd).map_err(EngineError::from)?;
    let cluster = cluster_on(ctx, branch.as_deref())?.map(|(cluster, _)| cluster);
    let mut found = loose_commits(ctx, &git.cwd, &state.onto, "HEAD", &known_commits(ctx, slot, cluster.as_deref())?)?;
    found.retain(|commit| !state.loose.contains(&same_after_rebase(commit)));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::called_process_error;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::tempdir::TempDir;
    use std::time::Duration;

    const TOGETHER: [&str; 9] = ["rev-parse", "--git-path", "rebase-merge/head-name", "--git-path", "rebase-apply/head-name", "--git-path", "rebase-merge", "--git-path", "MERGE_HEAD"];
    const FIRST: [&str; 3] = ["rev-parse", "--git-path", "rebase-merge/head-name"];

    /// 표시 파일만 보고 git 없이 가른다. git 폴더를 풀지 못하면 깨끗하다고 하지 않는다.
    #[test]
    fn marks_are_seen_without_git() {
        let dir = TempDir::new();
        let (own, linked, git_dir) = (dir.path().join("own"), dir.path().join("linked"), dir.path().join("shared/worktrees/linked"));
        for folder in [&own.join(".git"), &linked, &git_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(linked.join(".git"), format!("gitdir: {}\n", git_dir.display())).unwrap();
        for (tree, place) in [(&own, own.join(".git")), (&linked, git_dir.clone())] {
            assert!(no_marks(tree).unwrap());
            for mark in ["rebase-merge", "rebase-apply"] {
                std::fs::create_dir(place.join(mark)).unwrap();
                assert!(!no_marks(tree).unwrap(), "{mark}");
                std::fs::remove_dir(place.join(mark)).unwrap();
            }
            std::fs::write(place.join("MERGE_HEAD"), "1\n").unwrap();
            assert!(!no_marks(tree).unwrap());
        }
        std::fs::remove_dir_all(&git_dir).unwrap();
        assert!(!no_marks(&linked).unwrap() && !no_marks(dir.path()).unwrap());
        std::fs::write(linked.join(".git"), "모르는 글\n").unwrap();
        assert!(!no_marks(&linked).unwrap());
    }

    /// 네 자리를 한 번에 묻는다. 그 답이 실패거나 모자라면 하나씩 다시 묻고, 그래도 실패하면 첫 자리의 실패 글이다.
    #[test]
    fn places_are_asked_once_and_fail_with_the_old_text() {
        let dir = TempDir::new();
        let found = |git: &ScriptedGit| halted(&SlotGit { runner: git, cwd: dir.path().to_path_buf(), timeout: Duration::from_secs(1) });
        let git = ScriptedGit::new().answer(&TOGETHER, || ok(0, "g/a\r\ng/b\r\ng/c\r\ng/d\r\n", ""));
        assert_eq!(found(&git).unwrap(), None);
        assert_eq!(git.calls.borrow().len(), 1);

        for (code, listed) in [(128, ""), (0, "g/a\ng/b\ng/c\n")] {
            let mut git = ScriptedGit::new().answer(&TOGETHER, move || ok(code, listed, ""));
            for name in ["rebase-merge/head-name", "rebase-apply/head-name", "rebase-merge", "MERGE_HEAD"] {
                git = git.answer(&["rev-parse", "--git-path", name], move || ok(0, &format!("g/{name}\n"), ""));
            }
            assert_eq!(found(&git).unwrap(), None, "{code}");
            assert_eq!(git.calls.borrow().len(), 5, "{code}");
        }

        let broken = || ok(128, "", "fatal: not a git repository\n");
        let git = ScriptedGit::new().answer(&TOGETHER, broken).answer(&FIRST, broken);
        let PmError::Engine(error) = found(&git).unwrap_err() else { panic!("엔진 오류여야 한다") };
        assert_eq!(error.lines(), called_process_error(dir.path(), &FIRST, &broken().unwrap()).lines());
    }
}
