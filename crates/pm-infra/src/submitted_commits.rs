//! 묶음 브랜치의 커밋 가운데 `pm session submit` 을 거치지 않은 것 찾기.
//!
//! 라운드의 제출 기록 줄에 적힌 커밋 번호나 변경 내용의 값(`git patch-id --stable`)이 같으면 제출한 것이다. 재배치하면 번호는 바뀌어도 값은 같다.

use crate::cluster_store::cluster_live_members;
use crate::ctx::Ctx;
use crate::git::RealGit;
use crate::session_board::TicketFacts;
use crate::session_commit::git_ok;
use pm_core::exit::{EngineError, PmError};
use pm_core::regression_rules::short;
use pm_core::review_state::{implementation_reviews, PM_DIRECT_TIER};
use pm_core::session_rules::submit_records;
use std::collections::BTreeSet;
use std::path::Path;

/// `git log` 의 칸과 줄을 가르는 글자. 제목과 이름에 들지 않는다.
const FIELD: char = '\u{1f}';
const FORMAT: &str = "--format=%H%x1f%P%x1f%s%x1f%an%x1f%aI";

/// 제출을 거치지 않은 커밋 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LooseCommit {
    pub sha: String,
    /// 변경 내용의 값. 합친 커밋이면 빈 글이다.
    pub patch: String,
    pub subject: String,
    pub author: String,
    /// 지은이가 적은 시각. 재배치해도 그대로다.
    pub at: String,
}

impl LooseCommit {
    /// 사람이 보는 한 줄.
    pub fn shown(&self) -> String {
        format!("{} {} ({}, {})", short(&self.sha), self.subject, self.author, self.at)
    }
}

/// 제출한 커밋의 번호들과 변경 내용의 값들.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Submitted {
    shas: BTreeSet<String>,
    patches: BTreeSet<String>,
}

impl Submitted {
    pub fn extend(&mut self, commits: impl IntoIterator<Item = (String, String)>) {
        for (sha, patch) in commits {
            self.shas.insert(sha);
            // 합친 커밋의 빈 값은 다른 커밋과 견줄 것이 아니다.
            self.patches.extend(Some(patch).filter(|patch| !patch.is_empty()));
        }
    }
}

/// 라운드와 티켓 글의 제출 기록 줄에 적힌 커밋들. QA 라운드의 것도 든다.
pub fn submitted_of<'t>(texts: impl Iterator<Item = &'t str>) -> Submitted {
    let mut submitted = Submitted::default();
    submitted.extend(texts.flat_map(submit_records).flat_map(|record| record.commits));
    submitted
}

/// 묶음의 모든 티켓이 제출한 커밋들. 티켓을 읽지 못하면 안쪽 `Err` 의 까닭이다.
pub fn cluster_submitted(ctx: &Ctx, cluster: &str) -> Result<Result<Submitted, String>, PmError> {
    let mut submitted = Submitted::default();
    for member in cluster_live_members(&ctx.home, cluster, ctx.out)? {
        let ticket = match TicketFacts::load(ctx, &member)? {
            Ok(ticket) => ticket,
            Err(problem) => return Ok(Err(problem)),
        };
        let found = submitted_of(ticket.rounds.iter().map(|round| round.text.as_str()).chain([ticket.text.as_str()]));
        submitted.shas.extend(found.shas);
        submitted.patches.extend(found.patches);
    }
    Ok(Ok(submitted))
}

/// `base..branch` 가운데 제출도 마지막 구현 리뷰도 거치지 않은 커밋. 모두 PM 이 직접 한 티켓이면 리뷰가 없으므로 보지 않는다. 안쪽 `Err` 는 티켓을 읽지 못한
/// 까닭이다.
pub fn unreviewed_commits(ctx: &Ctx, tree: &Path, cluster: &str, base: &str, branch: &str) -> Result<Result<Vec<LooseCommit>, String>, PmError> {
    let mut submitted = match cluster_submitted(ctx, cluster)? {
        Ok(submitted) => submitted,
        Err(problem) => return Ok(Err(problem)),
    };
    let mut all_direct = true;
    for member in cluster_live_members(&ctx.home, cluster, ctx.out)? {
        let ticket = match TicketFacts::load(ctx, &member)? {
            Ok(ticket) => ticket,
            Err(problem) => return Ok(Err(problem)),
        };
        all_direct &= ticket.tier.as_deref() == Some(PM_DIRECT_TIER);
        submitted.extend(implementation_reviews(&ticket.rounds).iter().flat_map(|review| submit_records(&review.text)).flat_map(|record| record.unsubmitted()));
    }
    if all_direct {
        return Ok(Ok(Vec::new()));
    }
    loose_commits(ctx, tree, base, branch, &submitted).map(Ok)
}

/// 합친 커밋이 스스로 더한 내용이 있는가. 어느 부모에도 없는 줄이 있거나, 한쪽이 바꾼 파일을 다른 쪽의 것으로 둔 때다. git 이 저절로 합친 것도 이름 바꾸기가
/// 섞이면 참일 수 있다. 거짓이면 두 쪽의 변경이 모두 그대로 들어 있다.
pub fn adds_own_content(ctx: &Ctx, tree: &Path, merge: &str) -> Result<bool, EngineError> {
    let ask = |args: &[&str]| git_ok(ctx.git, tree, args);
    if !ask(&["diff-tree", "--cc", "--no-commit-id", "--no-ext-diff", "--no-textconv", merge])?.trim().is_empty() {
        return Ok(true);
    }
    let parents = ask(&["rev-parse", &format!("{merge}^@")])?;
    let [one, two] = parents.lines().collect::<Vec<_>>()[..] else { return Ok(true) };
    let bases = ctx.git.run(tree, &["merge-base", "--all", one, two], &[], None)?;
    let [base] = bases.stdout.lines().collect::<Vec<_>>()[..] else { return Ok(true) };
    let changed = |from: &str, to: &str| -> Result<BTreeSet<String>, EngineError> {
        Ok(ask(&["diff-tree", "-r", "-z", "--name-only", "--no-renames", from, to])?.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect())
    };
    let between = changed(one, two)?;
    for (kept, other) in [(one, two), (two, one)] {
        let from_kept = changed(kept, merge)?;
        if changed(base, other)?.iter().any(|path| between.contains(path) && !from_kept.contains(path)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `base..branch` 가운데 번호도 값도 `submitted` 에 없는 커밋들, 오래된 것부터. 합친 커밋은 번호로만 견준다. 바뀐 것이 없는 커밋과 스스로 더한 내용이
/// 없는 합친 커밋은 보지 않는다.
pub fn loose_commits(ctx: &Ctx, tree: &Path, base: &str, branch: &str, submitted: &Submitted) -> Result<Vec<LooseCommit>, PmError> {
    let listed = git_ok(ctx.git, tree, &["log", "--reverse", "--topo-order", FORMAT, branch, &format!("^{base}"), "--"])?;
    let git = RealGit::new(ctx.env)?;
    let mut found = Vec::new();
    for line in listed.lines() {
        let cells: Vec<&str> = line.split(FIELD).collect();
        let [sha, parents, subject, author, at] = cells.as_slice() else { unreachable!("다섯 칸을 청했다: {line}") };
        if submitted.shas.contains(*sha) {
            continue;
        }
        let patch = if parents.split(' ').count() > 1 {
            if !adds_own_content(ctx, tree, sha)? {
                continue;
            }
            String::new()
        } else {
            let patch = git.patch_id(tree, sha)?;
            if patch.is_empty() || submitted.patches.contains(&patch) {
                continue;
            }
            patch
        };
        found.push(LooseCommit { sha: sha.to_string(), patch, subject: subject.to_string(), author: author.to_string(), at: at.to_string() });
    }
    Ok(found)
}
