//! 저장소 하나의 통합 브랜치 — 받기, 합친 커밋 만들기, 올리기, 이 PC 맞추기 (ADR-0117).
//!
//! 합친 커밋은 작업 폴더 없이 만들어 먼저 원격에 올리고, 받아들인 뒤에 이 PC 의 브랜치를 감는다. 거절되면 이 PC 는 처음 그대로라 되돌릴 것이 없다.

use crate::areas_store::repo_protected;
use crate::board_git::Upstream;
use crate::ctx::Ctx;
use crate::finish_git::worktree_list;
use crate::git::CLONE_GIT_TIMEOUT;
use crate::paths::{display, resolve_lenient};
use crate::process::os_interrupt_raised;
use crate::record_push::{fetch_upstream, push_commit, Git, Pushed};
use crate::release_run::integration_branches;
use crate::session_board::records_of;
use crate::session_commit::with_slot_lock;
use crate::submitted_commits::{loose_commits, LooseCommit, Submitted};
use crate::submodule_git::resync_submodules_selective;
use crate::worktree_git::SlotGit;
use crate::worktree_pool::{slot_worktree_at, SlotOpError};
use pm_core::exit::{EngineError, PmError};
use pm_core::slot_git_rules::config_bool;
use std::path::{Path, PathBuf};

const REMOTE: &str = "origin";

fn engine_side(error: SlotOpError) -> PmError {
    match error {
        SlotOpError::Pm(error) => error,
        SlotOpError::Refused(refusal) => EngineError::new(refusal.type_name(), refusal.to_string()).into(),
    }
}

/// 통합 브랜치 하나. git 은 `tree`(종결은 묶음 슬롯, PM 의 제출은 통합 슬롯)에서 부른다.
pub struct Integration<'a> {
    ctx: &'a Ctx<'a>,
    tree: PathBuf,
    pub repo: String,
    pub branch: String,
    pub protected: bool,
    up: Option<Upstream>,
}

/// 받은 결과.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    /// `tip` 은 합칠 바탕(커밋이 없는 새 저장소면 None), `fresh` 는 원격에서 온 커밋의 수, `unsent` 는 함께 올라갈 이 PC 의 커밋이다.
    Ready { tip: Option<String>, fresh: usize, unsent: Vec<LooseCommit> },
    /// 이 PC 와 원격이 갈라졌다. 이 PC 에만 있는 커밋들이다.
    Split(Vec<LooseCommit>),
    Unreachable(String),
}

impl<'a> Integration<'a> {
    pub fn open(ctx: &'a Ctx<'a>, tree: &Path, repo: &str, branch: &str) -> Result<Integration<'a>, PmError> {
        let git = Git { runner: ctx.git, root: tree };
        let remote = git.run(None, &["config", "--get", &format!("remote.{REMOTE}.url")])?.code == 0;
        let up = remote.then(|| Upstream { remote: REMOTE.into(), branch: branch.into(), merge_ref: format!("refs/heads/{branch}") });
        let protected = repo_protected(&ctx.home, repo)?.iter().any(|name| name == branch);
        Ok(Integration { ctx, tree: tree.to_path_buf(), repo: repo.into(), branch: branch.into(), protected, up })
    }

    fn git(&self) -> Git<'_> {
        Git { runner: self.ctx.git, root: &self.tree }
    }

    fn note(&self, text: impl std::fmt::Display) {
        self.ctx.out.err_line(&text.to_string());
    }

    pub fn has_remote(&self) -> bool {
        self.up.is_some()
    }

    /// 사용자가 보는 이름. 원격이 있으면 `origin/<브랜치>` 다.
    pub fn shown(&self) -> String {
        if self.has_remote() { format!("{REMOTE}/{}", self.branch) } else { self.branch.clone() }
    }

    /// 원격에 없는 커밋이 이 PC 에 있는가. 마지막으로 받은 원격에서 보므로 오가지 않는다.
    pub fn has_unsent(&self) -> Result<bool, PmError> {
        Ok(match (self.local()?, self.tracked()?) {
            (Some(local), Some(tracked)) => !self.contains(&tracked, &local)?,
            // 원격에 아직 없는 브랜치. 막 만든 것은 부모의 끝을 가리켜 올릴 것이 없다.
            (Some(local), None) if self.has_remote() => {
                !self.git().text(None, &["rev-list", "-n", "1", &local, "--not", "--remotes"])?.trim().is_empty()
            }
            _ => false,
        })
    }

    fn local_ref(&self) -> String {
        format!("refs/heads/{}", self.branch)
    }

    pub fn local(&self) -> Result<Option<String>, PmError> {
        self.git().rev(&self.local_ref())
    }

    /// 이 PC 가 마지막으로 받은 원격의 끝.
    pub fn tracked(&self) -> Result<Option<String>, PmError> {
        self.up.as_ref().map_or(Ok(None), |up| self.git().rev(&up.tracking()))
    }

    /// 묶음의 범위를 재는 바탕. 이 PC 와 원격 가운데 다른 쪽을 담은 쪽이고, 갈라졌거나 같으면 이 PC 의 것이다.
    pub fn base(&self) -> Result<Option<String>, PmError> {
        Ok(match (self.local()?, self.tracked()?) {
            (Some(local), Some(tracked)) if self.git().contains(&tracked, &local)? => Some(tracked),
            (local, tracked) => local.or(tracked),
        })
    }

    pub fn contains(&self, newer: &str, older: &str) -> Result<bool, PmError> {
        self.git().contains(newer, older)
    }

    pub fn same_tree(&self, one: &str, two: &str) -> Result<bool, PmError> {
        let tree = |commit: &str| self.git().text(None, &["rev-parse", &format!("{commit}^{{tree}}")]);
        Ok(tree(one)? == tree(two)?)
    }

    /// `base` 에 없는 커밋들, 오래된 것부터.
    pub fn commits_between(&self, base: &str, tip: &str) -> Result<Vec<LooseCommit>, PmError> {
        loose_commits(self.ctx, &self.tree, base, tip, &Submitted::default())
    }

    /// 원격을 받아 이 PC 의 브랜치를 맞춘다.
    pub fn receive(&self) -> Result<Received, PmError> {
        let git = self.git();
        let before = self.tracked()?;
        if let Some(up) = &self.up {
            if let Err(why) = fetch_upstream(git, up, true, CLONE_GIT_TIMEOUT, &|text| self.note(text))? {
                return Ok(Received::Unreachable(why));
            }
            self.ctx.git.forget_remembered();
        }
        let ready = |tip: Option<String>, fresh: usize, unsent: Vec<LooseCommit>| Ok(Received::Ready { tip, fresh, unsent });
        let (local, tracked) = (self.local()?, self.tracked()?);
        let Some(origin) = tracked else { return ready(local, 0, Vec::new()) };
        let seen = before.or_else(|| local.clone());
        let fresh = match &seen {
            Some(seen) if *seen != origin && git.contains(&origin, seen)? => git.text(None, &["rev-list", "--count", &format!("{seen}..{origin}")])?.parse().unwrap_or(0),
            _ => 0,
        };
        let Some(local) = local else { return ready(Some(origin), fresh, Vec::new()) };
        if git.contains(&origin, &local)? {
            if local != origin {
                if let Err(why) = self.advance(Some(&local), &origin)? {
                    self.note(format!("이 PC 의 {} 를 원격에 맞추지 못했다. 원격의 것을 바탕으로 이어 간다. {why}", self.branch));
                }
            }
            return ready(Some(origin), fresh, Vec::new());
        }
        let own = self.commits_between(&origin, &local)?;
        if git.contains(&local, &origin)? {
            return ready(Some(local), fresh, own);
        }
        if !self.only_merges(&origin, &local)? {
            return Ok(Received::Split(own));
        }
        match self.move_back(&local, &origin)? {
            Ok(()) => ready(Some(origin), fresh, Vec::new()),
            Err(why) => {
                self.note(format!("이 PC 의 {} 에 남은 합친 커밋을 버리지 못했다. {why}", self.branch));
                Ok(Received::Split(own))
            }
        }
    }

    /// `origin..local` 의 첫 부모 줄이 모두, 다른 브랜치에 그대로 남아 있는 묶음을 합친 커밋인가. 종결이 이 PC 에만 합쳐 둔 것이고, 버려도 잃는 것이 없다.
    fn only_merges(&self, origin: &str, local: &str) -> Result<bool, PmError> {
        let git = self.git();
        for sha in git.text(None, &["rev-list", "--first-parent", &format!("{origin}..{local}")])?.lines() {
            let Some(merged) = git.rev(&format!("{sha}^2"))? else { return Ok(false) };
            let kept = git.text(None, &["for-each-ref", "--contains", &merged, "--format=%(refname)", "refs/heads/"])?;
            if !self.same_tree(sha, &merged)? || kept.lines().all(|name| name == self.local_ref()) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// 그 커밋이 원격(원격이 없으면 이 PC)의 끝에 들었으면, 첫 부모 줄에서 그것을 처음 담은 커밋.
    pub fn merged(&self, commit: &str) -> Result<Option<String>, PmError> {
        let git = self.git();
        let Some(tip) = (if self.has_remote() { self.tracked()? } else { self.local()? }) else { return Ok(None) };
        if !git.contains(&tip, commit)? {
            return Ok(None);
        }
        let after = git.text(None, &["rev-list", "--first-parent", "--reverse", &format!("{commit}..{tip}")])?;
        for sha in after.lines() {
            if git.contains(sha, commit)? {
                let itself = git.rev(&format!("{sha}^1"))?.as_deref() == Some(commit);
                return Ok(Some(if itself { commit.to_string() } else { sha.to_string() }));
            }
        }
        Ok(Some(commit.to_string()))
    }

    /// 묶음의 끝 `mine` 을 합친 커밋이 바꾼 파일. 그 커밋이 아니면(사용자가 손으로 합쳤거나 첫 커밋) None 이다. 앞과 견주면 남의 파일이 나온다.
    pub fn merged_files(&self, merged: &str, mine: &str) -> Result<Option<Vec<String>>, PmError> {
        let git = self.git();
        if git.rev(&format!("{merged}^2"))?.as_deref() != Some(mine) {
            return Ok(None);
        }
        let listed = git.text(None, &["diff-tree", "-r", "-z", "--name-only", "--no-renames", &format!("{merged}^1"), merged])?;
        Ok(Some(listed.split('\0').filter(|file| !file.is_empty()).map(str::to_string).collect()))
    }

    /// 통합 브랜치로 올린다. 저장소가 건 push 훅이 오래 돌 수 있어 시간 제한을 두지 않는다.
    pub fn send(&self, commit: &str) -> Result<Pushed, PmError> {
        let Some(up) = &self.up else { return Ok(Pushed::Accepted) };
        let pushed = push_commit(self.git(), up, commit, None, &|text| self.note(text))?;
        self.ctx.git.forget_remembered();
        Ok(pushed)
    }

    /// 통합 브랜치를 든 폴더와 그 슬롯 이름.
    pub fn holder(&self) -> Result<Option<(PathBuf, Option<String>)>, PmError> {
        let target = self.local_ref();
        let listed = worktree_list(self.ctx.git, &self.tree).map_err(EngineError::from)?;
        let Some((folder, _)) = listed.into_iter().find(|(_, reference)| reference.as_ref() == Some(&target)) else { return Ok(None) };
        // `.git` 을 잃은 슬롯에서 부른 git 은 위의 PM 홈을 고친다.
        slot_worktree_at(&folder).map_err(engine_side)?;
        let slot = records_of(self.ctx)?.lease_at(&self.ctx.home, &resolve_lenient(&folder)?)?.map(|lease| lease.slot.clone());
        Ok(Some((folder, slot)))
    }

    /// 앞에서 본 끝(`seen`)에 있는 이 PC 의 브랜치를 그 커밋까지 감는다. 그 사이 다른 쪽이 옮겼으면 옮기지 않는다. 안쪽 Err 는 감지 못한 까닭이다.
    pub fn advance(&self, seen: Option<&str>, commit: &str) -> Result<Result<(), String>, PmError> {
        self.move_to(seen, commit, &["merge", "-q", "--ff-only", commit])
    }

    /// 남은 커밋을 버리고 `to` 로 돌아간다. 고치던 파일과 겹치면 git 이 거절한다.
    fn move_back(&self, from: &str, to: &str) -> Result<Result<(), String>, PmError> {
        self.move_to(Some(from), to, &["reset", "-q", "--keep", to])
    }

    /// 브랜치를 든 폴더가 있으면 거기서 `args` 로, 없으면 ref 만 옮긴다. 든 폴더가 슬롯이면 그 슬롯의 잠금 안에서 한다(부르는 쪽의 폴더면 이미 쥐고 있다).
    fn move_to(&self, from: Option<&str>, to: &str, args: &[&str]) -> Result<Result<(), String>, PmError> {
        if from == Some(to) {
            return Ok(Ok(()));
        }
        let Some((folder, slot)) = self.holder()? else {
            let old = from.map_or_else(|| "0".repeat(to.len()), str::to_string);
            let output = self.git().run(None, &["update-ref", &self.local_ref(), to, &old])?;
            self.ctx.git.forget_remembered();
            return Ok(if output.code == 0 { Ok(()) } else { Err(output.stderr.trim().to_string()) });
        };
        let work = || -> Result<Result<(), String>, PmError> {
            let output = Git { runner: self.ctx.git, root: &folder }.run(None, args)?;
            self.ctx.git.forget_remembered();
            if output.code != 0 {
                return Ok(Err(format!("{}: {}", display(&folder), output.stderr.trim())));
            }
            resync_submodules_selective(self.ctx, &SlotGit::new(self.ctx.git, self.ctx.env, &folder)?)?;
            Ok(Ok(()))
        };
        match slot.filter(|_| resolve_lenient(&folder).ok() != resolve_lenient(&self.tree).ok()) {
            None => work(),
            Some(slot) => {
                let moved = with_slot_lock(self.ctx, &slot, &format!("{} 맞추기", self.branch), &os_interrupt_raised, work)?;
                Ok(moved.unwrap_or_else(|| Err("기다리다 끊겼다".into())))
            }
        }
    }

    /// 묶음을 합친 커밋. 작업 폴더, index, 브랜치는 그대로다. 안쪽 Err 는 git 이 만들지 못한 까닭이다.
    pub fn merged_commit(&self, base: Option<&str>, mine: &str, message: &str) -> Result<Result<String, String>, PmError> {
        let Some(base) = base else { return Ok(Ok(mine.to_string())) };
        let git = self.git();
        const SIGN: &str = "commit.gpgSign";
        let asked = git.run(None, &["config", "--type=bool", "--get", SIGN])?;
        let sign = config_bool(SIGN, asked.code, &asked.stdout, &asked.stderr, &display(&self.tree)).map_err(crate::worktree_git::SlotGitError::from)?;
        let tree = git.text(None, &["rev-parse", &format!("{mine}^{{tree}}")])?;
        let mut args = vec!["commit-tree"];
        args.extend((sign == Some(true)).then_some("-S"));
        args.extend(["-p", base, "-p", mine, "-m", message, &tree]);
        let made = git.run(None, &args)?;
        Ok(if made.code == 0 { Ok(made.stdout.trim().to_string()) } else { Err(made.stderr.trim().to_string()) })
    }
}

/// 통합 브랜치인가 — 저장소의 `base` 이거나 묶음 기록의 `base_branch` 다.
pub fn is_integration(ctx: &Ctx, repo: &str, branch: &str) -> Result<bool, PmError> {
    Ok(integration_branches(ctx, repo)?.iter().any(|name| name == branch))
}
