//! 브랜치 부모·보존 기록과 지우기 판정 (Python `infra/branch_store.py`, `_normalize_branch_name` 은 R2-09 몫).
//!
//! 기록은 저장소 공용 git 설정 `branch.<브랜치>.<키>` 에 있다. 판정 의미가 없는 git 실패는 `BranchParentError` 로 올린다(보존으로
//! 접지 않는다). 값은 표준 출력에서, 메시지와 "받은 글이 비었는가" 판정은 받은 글에서 읽는다(설계 6.1절 R1~R4).

use crate::areas_store::repo_protected;
use crate::board_git::path_exists;
use crate::clock::{now_utc, Clock};
use crate::ctx::Ctx;
use crate::paths::{resolve_lenient, slot_path};
use crate::worktree_git::{discover_bares, positional, received, same_resolved, worktree_entries, SlotGit, SlotGitError};
use pm_core::home::Home;
use pm_core::slot_git_rules::{
    branch_config_key, children_of, excerpt, left_right_counts, parent_record,
    parent_records, preserved_records, record_value, stash_subjects as stash_subjects_rule, stripped_value, BranchRecords, ParentRecord,
    SYMREF_BRANCH_PREFIX,
};
use pm_core::worktree_records::{
    Lease, BRANCH_DELETED, BRANCH_FORK_KEY, BRANCH_PARENT_KEY, BRANCH_PRESERVED, BRANCH_PRESERVED_AT_KEY,
    BRANCH_PRESERVED_REASON_KEY, BRANCH_REASON_ACKED, BRANCH_REASON_CHILDREN, BRANCH_REASON_DEFAULT,
    BRANCH_REASON_DELETE_REFUSED, BRANCH_REASON_MERGED, BRANCH_REASON_NO_PARENT, BRANCH_REASON_PARENT_GONE,
    BRANCH_REASON_PROTECTED, BRANCH_REASON_TIP_MOVED, BRANCH_REASON_UNMERGED, BRANCH_SLOT_KEY,
    GIT_CONFIG_UNSET_MISSING_RC, IS_ANCESTOR_FALSE_RC, LEASE_ROLE_READONLY, ORIGIN_BRANCH_PREFIX, ORIGIN_CONTAINS_TIP,
    ORIGIN_MISSING_TIP, ORIGIN_NO_BRANCH, PARENT_RECORDS_PATTERN, PRESERVED_RECORD_KEYS, PRESERVED_RECORD_PATTERN,
    REV_PARSE_MISSING_RC,
};
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::{py_truthy, JValue};
use std::collections::BTreeSet;

fn parent_error(text: String) -> SlotGitError {
    SlotGitError::BranchParent(text)
}

// ── 부모 기록 ─────────────────────────────────────────────────────────────

/// `_write_branch_config` — `branch.<브랜치>.<키>=<값>` 들을 쓴다. 종료 코드가 0 이 아니면 `BranchParentError`.
fn write_branch_config(git: &SlotGit, branch: &str, values: &[(&str, &str)], what: &str) -> Result<(), SlotGitError> {
    for (key, value) in values {
        let config_key = branch_config_key(branch, key);
        let output = git.run(&["config", &config_key, value])?;
        if output.code != 0 {
            return Err(parent_error(format!(
                "브랜치 {} {what} 쓰기 실패 — `git config {config_key} {value}` (rc={}): {}",
                py_repr_str(branch),
                output.code,
                excerpt(&received(&output))
            )));
        }
    }
    Ok(())
}

/// `record_branch_parent` — 부모 이름과 갈라진 커밋을 쓴다.
pub fn record_branch_parent(git: &SlotGit, branch: &str, parent: &str, fork: &str) -> Result<(), SlotGitError> {
    write_branch_config(git, branch, &[(BRANCH_PARENT_KEY, parent), (BRANCH_FORK_KEY, fork)], "부모 기록")
}

/// `_branch_parent_records` — 부모 기록 전체(설정 조회 한 번). 종료 코드 1 은 기록 없음(K9), 그 밖의 실패는 `BranchParentError`.
pub fn branch_parent_records(git: &SlotGit) -> Result<BranchRecords, SlotGitError> {
    let output = git.run(&["config", "--get-regexp", PARENT_RECORDS_PATTERN])?;
    parent_records(output.code, &output.stdout, &received(&output)).map_err(parent_error)
}

/// `read_branch_parent` — 그 브랜치의 부모 기록(둘 다 없으면 None, 하나만 있으면 기록 손상).
pub fn read_branch_parent(git: &SlotGit, branch: &str) -> Result<Option<ParentRecord>, SlotGitError> {
    parent_record(branch, &branch_parent_records(git)?).map_err(parent_error)
}

/// `branch_children` — 부모 기록이 `parent` 를 가리키는 브랜치(정렬).
pub fn branch_children(git: &SlotGit, parent: &str) -> Result<Vec<String>, SlotGitError> {
    Ok(children_of(&branch_parent_records(git)?, parent))
}

/// `_left_right_counts` — `rev-list --left-right --count <left>...<right>` 의 (왼쪽에만, 오른쪽에만).
pub fn left_right(git: &SlotGit, left: &str, right: &str) -> Result<(u64, u64), SlotGitError> {
    let range = format!("{left}...{right}");
    let output = git.run(&["rev-list", "--left-right", "--count", &range])?;
    left_right_counts(left, right, output.code, &output.stdout, &received(&output)).map_err(parent_error)
}

/// `_resolve_parent_ref` — (비교 ref, 원격·로컬이 둘 다 있을 때의 (origin 전용 수, 로컬 전용 수)).
pub fn resolve_parent_ref(git: &SlotGit, parent: &str) -> Result<(Option<String>, Option<(u64, u64)>), SlotGitError> {
    // 부모 이름(부모 기록, `task branch` 인자)은 비교 ref 로 `rev-list`·`merge-base`·`log`·`rev-parse` 의 위치 인자에 간다.
    positional(parent, "부모 브랜치")?;
    let has_origin = git.ref_exists(&format!("refs/remotes/origin/{parent}"))?;
    let has_local = git.ref_exists(&format!("refs/heads/{parent}"))?;
    let origin = format!("origin/{parent}");
    Ok(match (has_origin, has_local) {
        (false, false) => (None, None),
        (true, false) => (Some(origin), None),
        (false, true) => (Some(parent.to_string()), None),
        (true, true) => {
            let counts = left_right(git, &origin, parent)?;
            (Some(if counts.1 > 0 { parent.to_string() } else { origin }), Some(counts))
        }
    })
}

/// `parent_ref` — 부모와 비교할 ref(둘 다 없으면 None).
pub fn parent_ref(git: &SlotGit, parent: &str) -> Result<Option<String>, SlotGitError> {
    Ok(resolve_parent_ref(git, parent)?.0)
}

// ── 지우기 판정 ───────────────────────────────────────────────────────────

/// `BranchDeletion` — `delete_branch_by_rule` 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchDeletion {
    pub branch: String,
    pub action: String,
    pub reason: String,
    pub parent: Option<String>,
    pub parent_ref: Option<String>,
    pub children: Vec<String>,
    pub unmerged_commits: Vec<String>,
    pub origin: Option<String>,
    pub detail: Option<String>,
}

impl BranchDeletion {
    fn preserved(branch: &str, reason: &str) -> BranchDeletion {
        BranchDeletion {
            branch: branch.to_string(),
            action: BRANCH_PRESERVED.to_string(),
            reason: reason.to_string(),
            parent: None,
            parent_ref: None,
            children: Vec::new(),
            unmerged_commits: Vec::new(),
            origin: None,
            detail: None,
        }
    }

    /// 판정한 부모·비교 ref 를 싣는다.
    fn judged(mut self, parent: &str, compare_ref: &str) -> BranchDeletion {
        self.parent = Some(parent.to_string());
        self.parent_ref = Some(compare_ref.to_string());
        self
    }

    /// `summary` — 행동·사유 한 줄(슬롯 제거가 내는 문구).
    pub fn summary(&self) -> String {
        let head = format!("브랜치 {}", self.branch);
        let count = self.unmerged_commits.len();
        let parent_ref = self.parent_ref.as_deref().unwrap_or("None");
        if self.action == BRANCH_DELETED {
            if self.reason == BRANCH_REASON_ACKED {
                return format!("{head} 삭제 (합쳐지지 않은 커밋 {count}개 · 사용자 승인값)");
            }
            return format!("{head} 삭제 (부모 {parent_ref} 에 다 합쳐짐)");
        }
        let origin = match self.origin.as_deref() {
            Some(ORIGIN_NO_BRANCH) => "origin 에 브랜치 없음".to_string(),
            Some(ORIGIN_CONTAINS_TIP) => "origin 에 끝 커밋까지 있음".to_string(),
            Some(ORIGIN_MISSING_TIP) => "origin 브랜치에 끝 커밋 없음".to_string(),
            Some(other) => other.to_string(),
            None => "None".to_string(),
        };
        let detail = self.detail.as_deref().unwrap_or("None");
        let reason = match self.reason.as_str() {
            BRANCH_REASON_PROTECTED => "보호 브랜치".to_string(),
            BRANCH_REASON_DEFAULT => "공용 저장소 기본 브랜치".to_string(),
            BRANCH_REASON_CHILDREN => format!("자식 브랜치 {}", self.children.join(", ")),
            BRANCH_REASON_NO_PARENT => "부모 기록 없음 · 합쳐짐 판정 불가".to_string(),
            BRANCH_REASON_PARENT_GONE => {
                format!("부모 브랜치 {} 없음 · 합쳐짐 판정 불가", self.parent.as_deref().unwrap_or("None"))
            }
            BRANCH_REASON_UNMERGED => format!("부모 {parent_ref} 에 합쳐지지 않은 커밋 {count}개 · {origin}"),
            BRANCH_REASON_TIP_MOVED => format!("판정 뒤 끝 커밋이 바뀜 · {detail}"),
            BRANCH_REASON_DELETE_REFUSED => format!("git branch -D 거부 · {detail}"),
            other => unreachable!("판정이 만들지 않는 보존 사유: {other}"),
        };
        format!("{head} 보존 ({reason})")
    }
}

/// `_shared_default_branch` — 공용 git 폴더(`rev-parse --git-common-dir`)의 HEAD 브랜치 이름. 조회 실패와 브랜치 아닌 HEAD 는
/// `BranchParentError`.
pub fn shared_default_branch(git: &SlotGit) -> Result<String, SlotGitError> {
    let output = git.run(&["rev-parse", "--git-common-dir"])?;
    let common_dir = py_strip(&output.stdout).to_string();
    if output.code != 0 || common_dir.is_empty() {
        return Err(parent_error(format!(
            "`git rev-parse --git-common-dir` 실패 (rc={}): {} — 공용 저장소 기본 브랜치를 읽지 못해 브랜치를 지우지 않았다.",
            output.code,
            excerpt(&received(&output))
        )));
    }
    let output = git.run(&["--git-dir", &common_dir, "rev-parse", "--symbolic-full-name", "HEAD"])?;
    let reference = py_strip(&output.stdout);
    match reference.strip_prefix(SYMREF_BRANCH_PREFIX) {
        Some(name) if output.code == 0 => Ok(name.to_string()),
        _ => Err(parent_error(format!(
            "`git --git-dir {common_dir} rev-parse --symbolic-full-name HEAD` 실패 (rc={}): {} — 공용 저장소 기본 브랜치를 읽지 못해 브랜치를 지우지 않았다.",
            output.code,
            excerpt(&received(&output))
        ))),
    }
}

/// `_branch_tip` — `refs/heads/<branch>` 의 끝 커밋. 종료 코드 1 이고 표준 출력이 비면 없음(K7), 그 밖의 실패는 `BranchParentError`.
/// Python 은 받은 글(표준 출력 뒤 표준 오류)이 비었는지로 보아 표준 오류에 줄이 섞이면 없는 브랜치도 오류다(표준 오류가 섞였을 때만
/// 다르다).
/// `fresh` 면 기억한 답을 쓰지 않는다(지우기 직전 다시 읽기).
fn branch_tip(git: &SlotGit, branch: &str, fresh: bool) -> Result<Option<String>, SlotGitError> {
    let reference = format!("{SYMREF_BRANCH_PREFIX}{branch}^{{commit}}");
    let args = ["rev-parse", "--verify", "--quiet", reference.as_str()];
    let output = if fresh { git.run_fresh(&args)? } else { git.run(&args)? };
    let value = py_strip(&output.stdout);
    if output.code == 0 && !value.is_empty() {
        return Ok(Some(value.to_string()));
    }
    if output.code == REV_PARSE_MISSING_RC && value.is_empty() {
        return Ok(None);
    }
    Err(parent_error(format!(
        "브랜치 {} 끝 커밋 조회 실패 — `git rev-parse --verify` (rc={}): {}",
        py_repr_str(branch),
        output.code,
        excerpt(&received(&output))
    )))
}

/// `_is_ancestor_or_raise` — 0 참, 1 거짓, 그 밖은 `BranchParentError`.
fn is_ancestor_or_raise(git: &SlotGit, ancestor: &str, descendant: &str) -> Result<bool, SlotGitError> {
    let output = git.run(&["merge-base", "--is-ancestor", ancestor, descendant])?;
    match output.code {
        0 => Ok(true),
        IS_ANCESTOR_FALSE_RC => Ok(false),
        code => Err(parent_error(format!(
            "`git merge-base --is-ancestor {ancestor} {descendant}` 실패 (rc={code}): {}",
            excerpt(&received(&output))
        ))),
    }
}

/// `_commits_between` — `<base>..<tip>` 의 `<짧은 sha> <제목>` 줄(빈 줄 뺌).
fn commits_between(git: &SlotGit, base: &str, tip: &str) -> Result<Vec<String>, SlotGitError> {
    let range = format!("{base}..{tip}");
    let output = git.run(&["log", "--format=%h %s", &range])?;
    if output.code != 0 {
        return Err(parent_error(format!("`git log {range}` 실패 (rc={}): {}", output.code, excerpt(&received(&output)))));
    }
    Ok(py_splitlines(&output.stdout, false).into_iter().filter(|line| !py_strip(line).is_empty()).map(str::to_string).collect())
}

/// `_origin_state` — origin 에 이 브랜치의 끝 커밋이 올라가 있는가.
fn origin_state(git: &SlotGit, branch: &str, tip: &str) -> Result<&'static str, SlotGitError> {
    let origin_ref = format!("{ORIGIN_BRANCH_PREFIX}{branch}");
    if !git.ref_exists(&origin_ref)? {
        return Ok(ORIGIN_NO_BRANCH);
    }
    Ok(if is_ancestor_or_raise(git, tip, &origin_ref)? { ORIGIN_CONTAINS_TIP } else { ORIGIN_MISSING_TIP })
}

/// `delete_branch_by_rule` — 보호·기본 브랜치·자식·부모 기록·합쳐짐 차례로 판정하고, 지울 때는 판정 때의 끝 커밋과 지금 끝 커밋을
/// 기억을 쓰지 않는 조회로 다시 맞댄 뒤 `branch -D`. `git` 은 그 브랜치가 사는 저장소에 묶인 갇힌 git 이다.
pub fn delete_branch_by_rule(
    home: &Home,
    git: &SlotGit,
    branch: &str,
    repo: &str,
    acked: &BTreeSet<String>,
) -> Result<BranchDeletion, SlotGitError> {
    if repo_protected(home, repo)?.iter().any(|protected| protected == branch) {
        return Ok(BranchDeletion::preserved(branch, BRANCH_REASON_PROTECTED));
    }
    if branch == shared_default_branch(git)? {
        return Ok(BranchDeletion::preserved(branch, BRANCH_REASON_DEFAULT));
    }
    let children = branch_children(git, branch)?;
    if !children.is_empty() {
        return Ok(BranchDeletion { children, ..BranchDeletion::preserved(branch, BRANCH_REASON_CHILDREN) });
    }
    let Some(record) = read_branch_parent(git, branch)? else {
        return Ok(BranchDeletion::preserved(branch, BRANCH_REASON_NO_PARENT));
    };
    let parent = record.name;
    let Some(compare_ref) = parent_ref(git, &parent)? else {
        return Ok(BranchDeletion { parent: Some(parent), ..BranchDeletion::preserved(branch, BRANCH_REASON_PARENT_GONE) });
    };
    let Some(tip) = branch_tip(git, branch, false)? else {
        return Err(parent_error(format!(
            "브랜치 {} 가 없다(`refs/heads/{branch}`) — 끝 커밋을 읽지 못해 판정하지 않았다.",
            py_repr_str(branch)
        )));
    };
    let mut unmerged = Vec::new();
    if !is_ancestor_or_raise(git, &tip, &compare_ref)? {
        unmerged = commits_between(git, &compare_ref, &tip)?;
        if !acked.contains(branch) {
            let origin = origin_state(git, branch, &tip)?;
            return Ok(BranchDeletion {
                unmerged_commits: unmerged,
                origin: Some(origin.to_string()),
                ..BranchDeletion::preserved(branch, BRANCH_REASON_UNMERGED).judged(&parent, &compare_ref)
            });
        }
    }
    let current = branch_tip(git, branch, true)?;
    if current.as_deref() != Some(tip.as_str()) {
        let now = current.as_deref().unwrap_or("브랜치 없음");
        return Ok(BranchDeletion {
            unmerged_commits: unmerged,
            detail: Some(format!("판정 때 {tip} → 지금 {now}")),
            ..BranchDeletion::preserved(branch, BRANCH_REASON_TIP_MOVED).judged(&parent, &compare_ref)
        });
    }
    let output = git.run(&["branch", "-D", "--", branch])?;
    if output.code != 0 {
        let all = received(&output);
        let first_line = py_splitlines(&all, false).into_iter().map(py_strip).find(|line| !line.is_empty()).unwrap_or("");
        return Ok(BranchDeletion {
            unmerged_commits: unmerged,
            detail: Some(format!("rc={}: {first_line}", output.code)),
            ..BranchDeletion::preserved(branch, BRANCH_REASON_DELETE_REFUSED).judged(&parent, &compare_ref)
        });
    }
    let reason = if unmerged.is_empty() { BRANCH_REASON_MERGED } else { BRANCH_REASON_ACKED };
    Ok(BranchDeletion {
        action: BRANCH_DELETED.to_string(),
        unmerged_commits: unmerged,
        ..BranchDeletion::preserved(branch, reason).judged(&parent, &compare_ref)
    })
}

// ── 보존 기록 ─────────────────────────────────────────────────────────────

/// `record_preserved_branch` — 쓰던 슬롯·보존 시각(UTC)·사유를 쓴다.
pub fn record_preserved_branch(git: &SlotGit, clock: &dyn Clock, branch: &str, slot: &str, reason: &str) -> Result<(), SlotGitError> {
    let at = now_utc(clock);
    write_branch_config(
        git,
        branch,
        &[(BRANCH_SLOT_KEY, slot), (BRANCH_PRESERVED_AT_KEY, &at), (BRANCH_PRESERVED_REASON_KEY, reason)],
        "보존 기록",
    )
}

/// `clear_preserved_branch` — 보존 기록 세 키를 지운다. 없는 키(종료 코드 5)는 그대로(K8), 그 밖의 실패는 `BranchParentError`.
pub fn clear_preserved_branch(git: &SlotGit, branch: &str) -> Result<(), SlotGitError> {
    for key in PRESERVED_RECORD_KEYS {
        let config_key = branch_config_key(branch, key);
        let output = git.run(&["config", "--unset", &config_key])?;
        if output.code != 0 && output.code != GIT_CONFIG_UNSET_MISSING_RC {
            return Err(parent_error(format!(
                "브랜치 {} 보존 기록 지우기 실패 — `git config --unset {config_key}` (rc={}): {}",
                py_repr_str(branch),
                output.code,
                excerpt(&received(&output))
            )));
        }
    }
    Ok(())
}

/// `_read_preserved_records` — 보존 기록 전체(조회 한 번). 종료 코드 1 은 기록 없음(K9).
pub fn read_preserved_records(git: &SlotGit, repo: &str) -> Result<BranchRecords, SlotGitError> {
    let output = git.run(&["config", "--get-regexp", PRESERVED_RECORD_PATTERN])?;
    preserved_records(repo, output.code, &output.stdout, &received(&output)).map_err(parent_error)
}

/// `_unmerged_count` — 부모에 합쳐지지 않은 커밋 수(부모 기록이 없거나 부모 브랜치가 지워졌으면 None).
fn unmerged_count(git: &SlotGit, branch: &str, parent: Option<&str>) -> Result<Option<u64>, SlotGitError> {
    let Some(parent) = parent else { return Ok(None) };
    let Some(compare_ref) = parent_ref(git, parent)? else { return Ok(None) };
    Ok(Some(left_right(git, &compare_ref, &format!("{SYMREF_BRANCH_PREFIX}{branch}"))?.1))
}

/// `preserved_branches` 의 한 행.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedBranch {
    pub repo: String,
    pub name: String,
    pub slot: String,
    pub preserved_at: String,
    pub reason: String,
    pub parent: Option<String>,
    pub unmerged: Option<u64>,
}

/// `preserved_branches` — `.repos/*.git` 마다 보존 기록을 브랜치 이름 순으로. 세 키 가운데 일부만 있거나 기록된 브랜치가 없으면
/// 기록 손상 `BranchParentError`.
pub fn preserved_branches(ctx: &Ctx) -> Result<Vec<PreservedBranch>, SlotGitError> {
    let mut rows = Vec::new();
    for (repo, bare) in discover_bares(&ctx.home)? {
        let git = SlotGit::new(ctx.git, ctx.env, &bare)?;
        let mut records = read_preserved_records(&git, &repo)?;
        records.sort_by(|left, right| left.0.cmp(&right.0));
        for (branch, _) in &records {
            let missing: Vec<&str> =
                PRESERVED_RECORD_KEYS.iter().copied().filter(|key| record_value(&records, branch, key).is_none()).collect();
            if !missing.is_empty() {
                return Err(parent_error(format!(
                    "repo {} 브랜치 {} 보존 기록 손상 — {} 가 없다",
                    py_repr_str(&repo),
                    py_repr_str(branch),
                    missing.join(", ")
                )));
            }
            if branch_tip(&git, branch, false)?.is_none() {
                return Err(parent_error(format!(
                    "repo {} 보존 기록 손상 — 기록된 브랜치 {} 가 없다(`refs/heads/{branch}`)",
                    py_repr_str(&repo),
                    py_repr_str(branch)
                )));
            }
            let parent = read_branch_parent(&git, branch)?.map(|record| record.name);
            let value = |key: &str| record_value(&records, branch, key).expect("빠진 키는 앞에서 거절했다").to_string();
            rows.push(PreservedBranch {
                repo: repo.clone(),
                name: branch.clone(),
                slot: value(BRANCH_SLOT_KEY),
                preserved_at: value(BRANCH_PRESERVED_AT_KEY),
                reason: value(BRANCH_PRESERVED_REASON_KEY),
                unmerged: unmerged_count(&git, branch, parent.as_deref())?,
                parent,
            });
        }
    }
    Ok(rows)
}

// ── 비교 ref·기준 커밋·부모 상태 ──────────────────────────────────────────

/// `_origin_or_local_base_ref` — `parent_ref` 와 같은 판정이되 둘 다 없으면 이름 그대로, 로컬이 origin 에 없는 커밋을 가져 로컬을
/// 고르면 표준 오류에 두 수를 한 줄로 알린다.
pub fn origin_or_local_base_ref(ctx: &Ctx, git: &SlotGit, base_branch: &str, slot: &str) -> Result<String, SlotGitError> {
    let (reference, counts) = resolve_parent_ref(git, base_branch)?;
    let Some(reference) = reference else { return Ok(base_branch.to_string()) };
    if let Some((origin_ahead, local_ahead)) = counts.filter(|_| reference == base_branch) {
        ctx.out.err_line(&format!(
            "[정보] 슬롯 {slot} 로컬 브랜치 `{base_branch}` 이 `origin/{base_branch}` 보다 앞서 있다(origin 전용 {origin_ahead}커밋 · \
             로컬 전용 {local_ahead}커밋) — origin 대체를 건너뛰고 로컬 tip 을 쓴다."
        ));
    }
    Ok(reference)
}

/// `_resolve_base_commit` — 슬롯에서 `rev-parse --verify <ref>^{commit}` 의 커밋. 슬롯 폴더가 없거나 종료 코드가 0 이 아니면
/// None(K5, 객체 아님).
pub fn resolve_base_commit(ctx: &Ctx, slot: &str, base_ref: &str) -> Result<Option<String>, SlotGitError> {
    positional(base_ref, "기준 ref")?;
    let path = slot_path(&ctx.home, slot);
    if !path_exists(&path)? {
        return Ok(None);
    }
    let git = SlotGit::new(ctx.git, ctx.env, &path)?;
    let output = git.run(&["rev-parse", "--verify", &format!("{base_ref}^{{commit}}")])?;
    if output.code != 0 {
        return Ok(None);
    }
    Ok(stripped_value(&output.stdout))
}

/// `slot_git_status` 의 저장소 공용 값(부모 기록, stash 제목, 부모 이름별 비교 ref). 처음 한 번만 읽고 실패한 읽기는 남지 않는다.
#[derive(Debug, Default)]
pub struct SharedLookups {
    parents: Option<BranchRecords>,
    stash: Option<Vec<String>>,
    refs: Vec<(String, Option<String>)>,
}

/// `_shared_parent_records`.
pub fn shared_parent_records<'s>(shared: &'s mut SharedLookups, git: &SlotGit) -> Result<&'s BranchRecords, SlotGitError> {
    if shared.parents.is_none() {
        shared.parents = Some(branch_parent_records(git)?);
    }
    Ok(shared.parents.as_ref().expect("방금 채웠다"))
}

/// `_shared_stash_subjects`.
pub fn shared_stash_subjects<'s>(shared: &'s mut SharedLookups, git: &SlotGit) -> Result<&'s [String], SlotGitError> {
    if shared.stash.is_none() {
        shared.stash = Some(stash_subjects(git)?);
    }
    Ok(shared.stash.as_deref().expect("방금 채웠다"))
}

/// 슬롯 행의 `parent`.
#[derive(Clone, Debug, PartialEq)]
pub struct ParentStatus {
    pub name: String,
    /// 부모 기록의 갈라진 커밋(읽기 전용 슬롯은 기록 `git.base.commit` 값 그대로).
    pub fork: JValue,
    pub reference: Option<String>,
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
}

/// `_slot_parent_status` — 작업 슬롯은 현재 브랜치의 부모 기록, 읽기 전용 슬롯은 대여 기록 `git.base`. 비교 ref 가 있으면
/// `rev-list --left-right --count HEAD...<ref>` 의 (ahead, behind). 기록이 없거나 브랜치가 없으면 None.
/// 읽기 전용 슬롯의 `git.base.branch` 가 글이 아니면 엔진 오류다(엔진은 글만 쓴다).
pub fn slot_parent_status(
    git: &SlotGit,
    branch: Option<&str>,
    lease: Option<&Lease>,
    shared: &mut SharedLookups,
) -> Result<Option<ParentStatus>, SlotGitError> {
    let (name, fork) = match (lease, branch) {
        (Some(lease), _) if lease.role == LEASE_ROLE_READONLY => {
            let base = match &lease.git {
                Some(git @ JValue::Obj(_)) => git.get("base"),
                _ => None,
            };
            let Some(base @ JValue::Obj(_)) = base else { return Ok(None) };
            let Some(branch_value) = base.get("branch").filter(|value| py_truthy(value)) else { return Ok(None) };
            let JValue::Str(name) = branch_value else {
                return Err(pm_core::exit::EngineError::new(
                    "형식 오류",
                    format!("슬롯 {} 대여 기록의 git.base.branch 가 글이 아니다", py_repr_str(&lease.slot)),
                )
                .into());
            };
            (name.clone(), base.get("commit").cloned().unwrap_or(JValue::Null))
        }
        (_, None) => return Ok(None),
        (_, Some(branch)) => {
            let Some(record) = parent_record(branch, shared_parent_records(shared, git)?).map_err(parent_error)? else {
                return Ok(None);
            };
            (record.name, record.fork.map_or(JValue::Null, JValue::Str))
        }
    };
    let reference = match shared.refs.iter().find(|(known, _)| *known == name) {
        Some((_, reference)) => reference.clone(),
        None => {
            let reference = parent_ref(git, &name)?;
            shared.refs.push((name.clone(), reference.clone()));
            reference
        }
    };
    let (ahead, behind) = match &reference {
        Some(reference) => {
            let (ahead, behind) = left_right(git, "HEAD", reference)?;
            (Some(ahead), Some(behind))
        }
        None => (None, None),
    };
    Ok(Some(ParentStatus { name, fork, reference, ahead, behind }))
}

/// `_stash_subjects` — stash 제목 목록. 종료 코드가 0 이 아니면 `BranchParentError`.
pub fn stash_subjects(git: &SlotGit) -> Result<Vec<String>, SlotGitError> {
    let output = git.run(&["stash", "list", "--format=%gs"])?;
    stash_subjects_rule(output.code, &output.stdout, &received(&output)).map_err(parent_error)
}

// ── 브랜치 선-검사 ────────────────────────────────────────────────────────

/// `_local_branch_exists` — `refs/heads/<branch>` 가 있는가(F10: 1 없음, 그 밖의 실패는 엔진 오류).
pub fn local_branch_exists(git: &SlotGit, branch: &str) -> Result<bool, SlotGitError> {
    git.ref_exists(&format!("refs/heads/{branch}"))
}

/// `_branch_protected_upstream` — `<branch>@{upstream}` 의 브랜치 부분이 보호 목록이면 그 upstream 이름. 해소 실패·빈 이름·`/` 없는
/// 이름은 None(K6, upstream 없음이 128 이라 실패와 가를 수 없다).
pub fn branch_protected_upstream(git: &SlotGit, branch: &str, protected: &[String]) -> Result<Option<String>, SlotGitError> {
    let output = git.run(&["rev-parse", "--abbrev-ref", &format!("{branch}@{{upstream}}")])?;
    let name = py_strip(&output.stdout);
    if output.code != 0 {
        return Ok(None);
    }
    let Some((_, tracked)) = name.split_once('/') else { return Ok(None) };
    Ok(protected.iter().any(|protected| protected == tracked).then(|| name.to_string()))
}

/// `_non_branch_ref_kind` — `refs/remotes/<name>` 면 remote-tracking, `refs/tags/<name>` 면 태그.
pub fn non_branch_ref_kind(git: &SlotGit, name: &str) -> Result<Option<&'static str>, SlotGitError> {
    for (prefix, kind) in [("refs/remotes/", "remote-tracking ref"), ("refs/tags/", "태그")] {
        if git.ref_exists(&format!("{prefix}{name}"))? {
            return Ok(Some(kind));
        }
    }
    Ok(None)
}

/// `_branch_df_conflict` — 접두 부모(`a/b/c` → `a`, `a/b`)가 로컬 브랜치로 있으면 그 이름.
pub fn branch_df_conflict(git: &SlotGit, branch: &str) -> Result<Option<String>, SlotGitError> {
    let parts: Vec<&str> = branch.split('/').collect();
    for end in 1..parts.len() {
        let parent = parts[..end].join("/");
        if local_branch_exists(git, &parent)? {
            return Ok(Some(parent));
        }
    }
    Ok(None)
}

/// `_branch_checked_out_elsewhere` — 이 슬롯이 아닌 작업 폴더가 그 브랜치를 쥐고 있으면 그 경로. 목록 조회 실패(F7)와 경로 해석의
/// OS 오류(F12)는 엔진 오류다.
pub fn branch_checked_out_elsewhere(home: &Home, git: &SlotGit, branch: &str, slot: &str) -> Result<Option<String>, SlotGitError> {
    let output = git.run_checked(&["worktree", "list", "--porcelain"])?;
    let self_path = resolve_lenient(&slot_path(home, slot))?;
    for worktree in worktree_entries(home, &output.stdout)? {
        if worktree.bare || worktree.branch.as_deref() != Some(branch) {
            continue;
        }
        if !same_resolved(&worktree.path, &self_path)? {
            return Ok(Some(worktree.path));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    //! Python 시험 6개(설계 12.2절 4·24·27·28·40·41)와 실제 저장소에서 설계 5.2절 호출 순서·끝 상태(부모 기록, 비교 ref, 지우기
    //! 판정 아홉 갈래, 보존 기록), 끝 커밋 다시 읽기의 기억 우회(S5), 표준 오류 섞임(D1)·F10.
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::{CachingGit, GitError, GitOutput, GitRunner, RealGit};
    use crate::worktree_git::slot_fixture::*;
    use std::path::Path;
    use std::time::Duration;

    fn deletion(home: &SlotHome, git: &SlotGit, branch: &str, acked: &[&str]) -> BranchDeletion {
        let acked: BTreeSet<String> = acked.iter().map(|branch| branch.to_string()).collect();
        delete_branch_by_rule(&home.home, git, branch, "R", &acked).unwrap()
    }

    /// 지우기 판정이 부모 기록과 비교 ref 를 읽는 앞 7 호출(공용 기본 브랜치 2, 자식 1, 부모 1, 비교 ref 3).
    fn judged_prefix() -> Vec<String> {
        [
            "cap {bare} | rev-parse --git-common-dir | 1800",
            "cap {bare} | --git-dir . rev-parse --symbolic-full-name HEAD | 1800",
            r"cap {bare} | config --get-regexp ^branch\..*\.pm-(parent|fork)$ | 1800",
            r"cap {bare} | config --get-regexp ^branch\..*\.pm-(parent|fork)$ | 1800",
            "cap {bare} | show-ref --verify --quiet refs/remotes/origin/main | 1800",
            "cap {bare} | show-ref --verify --quiet refs/heads/main | 1800",
            "cap {bare} | rev-list --left-right --count origin/main...main | 1800",
        ]
        .map(String::from)
        .to_vec()
    }

    fn lines(home: &SlotHome, recorder: &Recorder, shas: &[(&str, &str)]) -> Vec<String> {
        home.call_lines(&recorder.take())
            .into_iter()
            .map(|line| shas.iter().fold(line, |line, (sha, mark)| line.replace(sha, mark)))
            .collect()
    }

    fn with(prefix: Vec<String>, rest: &[&str]) -> Vec<String> {
        prefix.into_iter().chain(rest.iter().map(|line| line.to_string())).collect()
    }

    #[test]
    fn records_refs_and_deletion_rules_follow_measured_calls() {
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let (out, stderr) = home.out();
        let ctx = home.ctx(&recorder, &out);
        let slot = SlotGit::new(&recorder, &home.env, &home.slot).unwrap();
        let bare = SlotGit::new(&recorder, &home.env, &home.bare).unwrap();
        home.git(&home.slot, &["checkout", "-q", "-b", "t1", "origin/main"]);
        let fork = home.sha(&home.slot, "HEAD");
        let shas = [(fork.as_str(), "{fork}")];

        record_branch_parent(&slot, "t1", "main", &fork).unwrap();
        assert_eq!(read_branch_parent(&slot, "t1").unwrap(), Some(ParentRecord { name: "main".into(), fork: Some(fork.clone()) }));
        assert_eq!(branch_children(&slot, "main").unwrap(), ["t1"]);
        assert_eq!(parent_ref(&slot, "main").unwrap().as_deref(), Some("origin/main"));
        assert_eq!(origin_or_local_base_ref(&ctx, &slot, "main", SLOT).unwrap(), "origin/main");
        assert_eq!(resolve_base_commit(&ctx, SLOT, "origin/main").unwrap().as_deref(), Some(fork.as_str()));
        let mut shared = SharedLookups::default();
        let status = slot_parent_status(&slot, Some("t1"), None, &mut shared).unwrap().unwrap();
        assert_eq!(
            status,
            ParentStatus { name: "main".into(), fork: JValue::Str(fork.clone()), reference: Some("origin/main".into()), ahead: Some(0), behind: Some(0) }
        );
        assert_eq!(pm_core::slot_git_rules::branch_stash_count(&stash_subjects(&slot).unwrap(), "t1"), 0);
        assert!(local_branch_exists(&slot, "t1").unwrap());
        assert_eq!(branch_protected_upstream(&slot, "t1", &["main".to_string()]).unwrap().as_deref(), Some("origin/main"));
        assert_eq!(non_branch_ref_kind(&slot, "origin/main").unwrap(), Some("remote-tracking ref"));
        assert_eq!(branch_df_conflict(&slot, "t1/x").unwrap().as_deref(), Some("t1"));
        let holder = branch_checked_out_elsewhere(&home.home, &slot, "t1", "work/R_9").unwrap().unwrap();
        assert_eq!(home.shown(&holder), "{slot}");
        assert_eq!(
            lines(&home, &recorder, &shas),
            [
                "cap {slot} | config branch.t1.pm-parent main | 1800",
                "cap {slot} | config branch.t1.pm-fork {fork} | 1800",
                r"cap {slot} | config --get-regexp ^branch\..*\.pm-(parent|fork)$ | 1800",
                r"cap {slot} | config --get-regexp ^branch\..*\.pm-(parent|fork)$ | 1800",
                "cap {slot} | show-ref --verify --quiet refs/remotes/origin/main | 1800",
                "cap {slot} | show-ref --verify --quiet refs/heads/main | 1800",
                "cap {slot} | rev-list --left-right --count origin/main...main | 1800",
                "cap {slot} | show-ref --verify --quiet refs/remotes/origin/main | 1800",
                "cap {slot} | show-ref --verify --quiet refs/heads/main | 1800",
                "cap {slot} | rev-list --left-right --count origin/main...main | 1800",
                "cap {slot} | rev-parse --verify origin/main^{commit} | 1800",
                r"cap {slot} | config --get-regexp ^branch\..*\.pm-(parent|fork)$ | 1800",
                "cap {slot} | show-ref --verify --quiet refs/remotes/origin/main | 1800",
                "cap {slot} | show-ref --verify --quiet refs/heads/main | 1800",
                "cap {slot} | rev-list --left-right --count origin/main...main | 1800",
                "cap {slot} | rev-list --left-right --count HEAD...origin/main | 1800",
                "cap {slot} | stash list --format=%gs | 1800",
                "cap {slot} | show-ref --verify --quiet refs/heads/t1 | 1800",
                "cap {slot} | rev-parse --abbrev-ref t1@{upstream} | 1800",
                "cap {slot} | show-ref --verify --quiet refs/remotes/origin/main | 1800",
                "cap {slot} | show-ref --verify --quiet refs/heads/t1 | 1800",
                "cap {slot} | worktree list --porcelain | 1800",
            ]
        );
        assert_eq!(stderr.text(), "", "origin 을 고르면 알림 줄이 없다");

        // 합쳐짐: 판정 7 + 끝 커밋 + 조상 + 다시 읽기(기억 없음) + 지우기.
        home.git(&home.slot, &["checkout", "-q", "--detach"]);
        let merged = deletion(&home, &bare, "t1", &[]);
        assert_eq!((merged.action.as_str(), merged.reason.as_str()), (BRANCH_DELETED, BRANCH_REASON_MERGED));
        assert_eq!(merged.summary(), "브랜치 t1 삭제 (부모 origin/main 에 다 합쳐짐)");
        assert_eq!(
            lines(&home, &recorder, &shas),
            with(judged_prefix(), &[
                "cap {bare} | rev-parse --verify --quiet refs/heads/t1^{commit} | 1800",
                "cap {bare} | merge-base --is-ancestor {fork} origin/main | 1800",
                "fresh {bare} | rev-parse --verify --quiet refs/heads/t1^{commit} | 1800",
                "cap {bare} | branch -D -- t1 | 1800",
            ])
        );
        assert_eq!(home.git_code(&home.bare, &["show-ref", "--verify", "--quiet", "refs/heads/t1"]), 1, "끝 상태: 지워짐");

        // 합쳐지지 않음(승인 없음 → 보존 + origin 없음, 승인 → 지움).
        home.git(&home.slot, &["checkout", "-q", "-b", "t2", "origin/main"]);
        std::fs::write(home.slot.join("new.txt"), "n\n").unwrap();
        home.git(&home.slot, &["add", "-A"]);
        home.git(&home.slot, &["commit", "-q", "-m", "t2 커밋"]);
        let t2 = home.sha(&home.slot, "HEAD");
        record_branch_parent(&slot, "t2", "main", &fork).unwrap();
        home.git(&home.slot, &["checkout", "-q", "--detach"]);
        recorder.take();
        let shas = [(fork.as_str(), "{fork}"), (t2.as_str(), "{t2}")];
        let unmerged = deletion(&home, &bare, "t2", &[]);
        assert_eq!((unmerged.reason.as_str(), unmerged.origin.as_deref()), (BRANCH_REASON_UNMERGED, Some(ORIGIN_NO_BRANCH)));
        assert_eq!(unmerged.unmerged_commits, [format!("{} t2 커밋", &t2[..7])]);
        assert_eq!(unmerged.summary(), "브랜치 t2 보존 (부모 origin/main 에 합쳐지지 않은 커밋 1개 · origin 에 브랜치 없음)");
        let unmerged_tail = [
            "cap {bare} | rev-parse --verify --quiet refs/heads/t2^{commit} | 1800",
            "cap {bare} | merge-base --is-ancestor {t2} origin/main | 1800",
            "cap {bare} | log --format=%h %s origin/main..{t2} | 1800",
        ];
        let mut expected = with(judged_prefix(), &unmerged_tail);
        expected.push("cap {bare} | show-ref --verify --quiet refs/remotes/origin/t2 | 1800".into());
        assert_eq!(lines(&home, &recorder, &shas), expected);
        let acked = deletion(&home, &bare, "t2", &["t2"]);
        assert_eq!((acked.action.as_str(), acked.reason.as_str()), (BRANCH_DELETED, BRANCH_REASON_ACKED));
        let mut expected = with(judged_prefix(), &unmerged_tail);
        expected.push("fresh {bare} | rev-parse --verify --quiet refs/heads/t2^{commit} | 1800".into());
        expected.push("cap {bare} | branch -D -- t2 | 1800".into());
        assert_eq!(lines(&home, &recorder, &shas), expected);

        // 보호(호출 없음), 공용 기본 브랜치(2 호출).
        assert_eq!(deletion(&home, &bare, "develop", &[]).reason, BRANCH_REASON_PROTECTED);
        assert!(recorder.take().is_empty());
        home.git(&home.bare, &["symbolic-ref", "HEAD", "refs/heads/release"]);
        assert_eq!(deletion(&home, &bare, "release", &[]).reason, BRANCH_REASON_DEFAULT);
        assert_eq!(lines(&home, &recorder, &shas), judged_prefix()[..2].to_vec());
        home.git(&home.bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);

        // 자식(3), 부모 기록 없음(4), 부모 사라짐(6).
        home.git(&home.slot, &["checkout", "-q", "-b", "t3", "origin/main"]);
        record_branch_parent(&slot, "t3", "main", &fork).unwrap();
        home.git(&home.slot, &["branch", "t4"]);
        record_branch_parent(&slot, "t4", "t3", &fork).unwrap();
        recorder.take();
        let children = deletion(&home, &bare, "t3", &[]);
        assert_eq!((children.reason.as_str(), children.children.clone()), (BRANCH_REASON_CHILDREN, vec!["t4".to_string()]));
        assert_eq!(lines(&home, &recorder, &shas), judged_prefix()[..3].to_vec());
        home.git(&home.slot, &["branch", "t5"]);
        assert_eq!(deletion(&home, &bare, "t5", &[]).reason, BRANCH_REASON_NO_PARENT);
        assert_eq!(lines(&home, &recorder, &shas), judged_prefix()[..4].to_vec());
        record_branch_parent(&slot, "t5", "gone", &fork).unwrap();
        recorder.take();
        let gone = deletion(&home, &bare, "t5", &[]);
        assert_eq!((gone.reason.as_str(), gone.parent.as_deref()), (BRANCH_REASON_PARENT_GONE, Some("gone")));
        assert_eq!(
            lines(&home, &recorder, &shas),
            with(judged_prefix()[..4].to_vec(), &[
                "cap {bare} | show-ref --verify --quiet refs/remotes/origin/gone | 1800",
                "cap {bare} | show-ref --verify --quiet refs/heads/gone | 1800",
            ])
        );

        // 다른 작업 폴더가 쥠(11 호출, git 출력 첫 줄).
        record_branch_parent(&slot, "t4", "main", &fork).unwrap();
        home.git(&home.slot, &["checkout", "-q", "t4"]);
        recorder.take();
        let refused = deletion(&home, &bare, "t4", &[]);
        assert_eq!(refused.reason, BRANCH_REASON_DELETE_REFUSED);
        // 거절 글은 git 판마다 다르다(2.25 `Cannot delete branch … checked out at`, 2.43 `cannot delete branch … used by worktree at`).
        // 엔진은 첫 줄을 그대로 옮기므로 기대값은 같은 상태에서 같은 명령을 직접 돌린 git 의 첫 줄이다.
        let direct = RealGit::new(&home.env).unwrap().run(&home.bare, &["branch", "-D", "--", "t4"], &[], None).unwrap();
        assert_ne!(direct.code, 0, "전제: git 이 다시 거절한다 {direct:?}");
        let direct_first = direct.stderr.lines().map(str::trim).find(|line| !line.is_empty()).unwrap();
        assert_eq!(home.shown(refused.detail.as_deref().unwrap()), home.shown(&format!("rc={}: {direct_first}", direct.code)));
        assert_eq!(
            lines(&home, &recorder, &shas),
            with(judged_prefix(), &[
                "cap {bare} | rev-parse --verify --quiet refs/heads/t4^{commit} | 1800",
                "cap {bare} | merge-base --is-ancestor {fork} origin/main | 1800",
                "fresh {bare} | rev-parse --verify --quiet refs/heads/t4^{commit} | 1800",
                "cap {bare} | branch -D -- t4 | 1800",
            ])
        );
        home.git(&home.slot, &["checkout", "-q", "--detach"]);

        // 보존 기록·목록·지우기.
        record_preserved_branch(&bare, &FIXED_CLOCK, "t5", SLOT, BRANCH_REASON_UNMERGED).unwrap();
        let rows = preserved_branches(&ctx).unwrap();
        assert_eq!(
            rows,
            [PreservedBranch {
                repo: "R".into(),
                name: "t5".into(),
                slot: SLOT.into(),
                preserved_at: FIXED_UTC.into(),
                reason: BRANCH_REASON_UNMERGED.into(),
                parent: Some("gone".into()),
                unmerged: None,
            }]
        );
        clear_preserved_branch(&bare, "t5").unwrap();
        assert_eq!(
            lines(&home, &recorder, &shas),
            [
                "cap {bare} | config branch.t5.pm-slot work/R_1 | 1800".to_string(),
                format!("cap {{bare}} | config branch.t5.pm-preserved-at {FIXED_UTC} | 1800"),
                "cap {bare} | config branch.t5.pm-preserved-reason unmerged | 1800".into(),
                r"cap {bare} | config --get-regexp ^branch\..*\.pm-(slot|preserved-at|preserved-reason)$ | 1800".into(),
                "cap {bare} | rev-parse --verify --quiet refs/heads/t5^{commit} | 1800".into(),
                r"cap {bare} | config --get-regexp ^branch\..*\.pm-(parent|fork)$ | 1800".into(),
                "cap {bare} | show-ref --verify --quiet refs/remotes/origin/gone | 1800".into(),
                "cap {bare} | show-ref --verify --quiet refs/heads/gone | 1800".into(),
                "cap {bare} | config --unset branch.t5.pm-slot | 1800".into(),
                "cap {bare} | config --unset branch.t5.pm-preserved-at | 1800".into(),
                "cap {bare} | config --unset branch.t5.pm-preserved-reason | 1800".into(),
            ]
        );
        assert!(preserved_branches(&ctx).unwrap().is_empty(), "끝 상태: 보존 기록이 없다");
        clear_preserved_branch(&bare, "t5").unwrap();
    }

    /// 끝 커밋 다시 읽기는 기억 실행기 아래에서도 기억한 답을 쓰지 않는다(S5). 판정 뒤 브랜치가 옮겨지면 tip-moved 로 보존한다.
    #[test]
    fn tip_reread_bypasses_caching_runner() {
        struct MoveOnAncestor<'a> {
            inner: &'a dyn GitRunner,
            home: &'a SlotHome,
            to: String,
        }
        impl GitRunner for MoveOnAncestor<'_> {
            fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
                if args.first() == Some(&"merge-base") {
                    self.home.git(&self.home.bare, &["update-ref", "refs/heads/t1", &self.to]);
                }
                self.inner.run(cwd, args, env_add, timeout)
            }
        }
        let home = SlotHome::new();
        home.git(&home.slot, &["checkout", "-q", "-b", "t1", "origin/main"]);
        let fork = home.sha(&home.slot, "HEAD");
        let real = RealGit::new(&home.env).unwrap();
        record_branch_parent(&SlotGit::new(&real, &home.env, &home.slot).unwrap(), "t1", "main", &fork).unwrap();
        std::fs::write(home.slot.join("moved.txt"), "m\n").unwrap();
        home.git(&home.slot, &["add", "-A"]);
        home.git(&home.slot, &["commit", "-q", "-m", "moved"]);
        let moved = home.sha(&home.slot, "HEAD");
        home.git(&home.slot, &["checkout", "-q", "--detach"]);
        home.git(&home.bare, &["update-ref", "refs/heads/t1", &fork]);
        let hook = MoveOnAncestor { inner: &real, home: &home, to: moved.clone() };
        let caching = CachingGit::new(&hook);
        let bare = SlotGit::new(&caching, &home.env, &home.bare).unwrap();
        let result = deletion(&home, &bare, "t1", &[]);
        assert_eq!(result.reason, BRANCH_REASON_TIP_MOVED, "{result:?}");
        assert_eq!(result.detail, Some(format!("판정 때 {fork} → 지금 {moved}")));
        assert_eq!(home.sha(&home.bare, "refs/heads/t1"), moved, "끝 상태: 지우지 않았다");
    }

    #[test]
    fn judgement_ancestor_query_failure_raises() {
        // 12.2절 4: `merge-base --is-ancestor` 가 0·1 이 아니면 BranchParentError, `branch -D` 를 부르지 않는다.
        let home = SlotHome::bare_only();
        let git = ScriptedGit::new()
            .answer(&["rev-parse", "--git-common-dir"], || ok(0, ".\n", ""))
            .answer(&["--git-dir", ".", "rev-parse", "--symbolic-full-name", "HEAD"], || ok(0, "refs/heads/main\n", ""))
            .answer(&["config", "--get-regexp", PARENT_RECORDS_PATTERN], || ok(0, "branch.A_1.pm-parent develop\nbranch.A_1.pm-fork abc\n", ""))
            .answer(&["show-ref", "--verify", "--quiet", "refs/remotes/origin/develop"], || ok(0, "", ""))
            .answer(&["show-ref", "--verify", "--quiet", "refs/heads/develop"], || ok(0, "", ""))
            .answer(&["rev-list", "--left-right", "--count", "origin/develop...develop"], || ok(0, "0\t0\n", ""))
            .answer(&["rev-parse", "--verify", "--quiet", "refs/heads/A_1^{commit}"], || ok(0, "abc\n", ""))
            .answer(&["merge-base", "--is-ancestor", "abc", "origin/develop"], || ok(128, "", "fatal: Not a valid commit name\n"));
        let slot_git = SlotGit::new(&git, &home.env, &home.bare).unwrap();
        let error = delete_branch_by_rule(&home.home, &slot_git, "A_1", "A", &BTreeSet::new()).unwrap_err();
        assert_eq!(error.type_name(), "BranchParentError");
        assert_eq!(error.to_string(), "`git merge-base --is-ancestor abc origin/develop` 실패 (rc=128): fatal: Not a valid commit name");
        assert_eq!(git.count(&["branch", "-D", "--", "A_1"]), 0);
    }

    #[test]
    fn deletion_origin_states_local_ahead_parent_and_missing_tip() {
        // 기대값은 Python `branch_store` 판의 값과 글(같은 저장소 꼴에서 Python 판을 돌려 맞췄다).
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let (out, stderr) = home.out();
        let ctx = home.ctx(&real, &out);
        let slot = SlotGit::new(&real, &home.env, &home.slot).unwrap();
        let bare = SlotGit::new(&real, &home.env, &home.bare).unwrap();
        let fork = home.sha(&home.bare, "refs/heads/main");
        home.git(&home.slot, &["checkout", "-q", "-b", "t2", "origin/main"]);
        home.git(&home.slot, &["commit", "-q", "--allow-empty", "-m", "t2 커밋"]);
        let tip = home.sha(&home.slot, "HEAD");
        record_branch_parent(&slot, "t2", "main", &fork).unwrap();
        // (1) 합쳐지지 않은 t2 의 origin 칸: origin/t2 가 끝 커밋을 품으면 contains-tip, 갈라진 커밋이면 missing-tip.
        home.git(&home.bare, &["update-ref", "refs/remotes/origin/t2", &tip]);
        let contains = deletion(&home, &bare, "t2", &[]);
        assert_eq!((contains.reason.as_str(), contains.origin.as_deref()), (BRANCH_REASON_UNMERGED, Some(ORIGIN_CONTAINS_TIP)));
        assert_eq!(contains.summary(), "브랜치 t2 보존 (부모 origin/main 에 합쳐지지 않은 커밋 1개 · origin 에 끝 커밋까지 있음)");
        home.git(&home.bare, &["update-ref", "refs/remotes/origin/t2", &fork]);
        let missing = deletion(&home, &bare, "t2", &[]);
        assert_eq!(missing.origin.as_deref(), Some(ORIGIN_MISSING_TIP));
        assert_eq!(missing.summary(), "브랜치 t2 보존 (부모 origin/main 에 합쳐지지 않은 커밋 1개 · origin 브랜치에 끝 커밋 없음)");
        // (2) 로컬 main 이 origin/main 보다 앞서면 비교 ref 는 로컬이고, 기준 ref 를 고를 때 알림 한 줄을 쓴다.
        home.git(&home.bare, &["update-ref", "refs/heads/main", &tip]);
        assert_eq!(parent_ref(&slot, "main").unwrap().as_deref(), Some("main"));
        assert_eq!(stderr.text(), "");
        assert_eq!(origin_or_local_base_ref(&ctx, &slot, "main", SLOT).unwrap(), "main");
        assert_eq!(
            stderr.text(),
            "[정보] 슬롯 work/R_1 로컬 브랜치 `main` 이 `origin/main` 보다 앞서 있다(origin 전용 0커밋 · 로컬 전용 1커밋) — origin 대체를 건너뛰고 로컬 tip 을 쓴다.\n"
        );
        // (3) 부모 기록만 있고 브랜치가 없으면 보존이 아니라 판정 거절이다.
        record_branch_parent(&bare, "ghost", "main", &fork).unwrap();
        let acked = BTreeSet::new();
        let error = delete_branch_by_rule(&home.home, &bare, "ghost", "R", &acked).unwrap_err();
        assert_eq!(error.type_name(), "BranchParentError");
        assert_eq!(error.to_string(), "브랜치 'ghost' 가 없다(`refs/heads/ghost`) — 끝 커밋을 읽지 못해 판정하지 않았다.");
        // (4) 끝 커밋 조회의 종료 코드 1 은 표준 출력이 빌 때만 없음이다. 표준 오류에 섞인 줄은 판정을 바꾸지 않는다(F-006, Python 은
        // 받은 글로 보아 오류).
        let tip_query = ["rev-parse", "--verify", "--quiet", "refs/heads/x^{commit}"];
        let noisy = ScriptedGit::new().answer(&tip_query, || ok(1, "", "trace: 잡음\n"));
        assert_eq!(branch_tip(&SlotGit::new(&noisy, &home.env, &home.bare).unwrap(), "x", false).unwrap(), None);
        let odd = ScriptedGit::new().answer(&tip_query, || ok(1, "junk\n", ""));
        let error = branch_tip(&SlotGit::new(&odd, &home.env, &home.bare).unwrap(), "x", false).unwrap_err();
        assert_eq!(error.type_name(), "BranchParentError");
        assert_eq!(error.to_string(), "브랜치 'x' 끝 커밋 조회 실패 — `git rev-parse --verify` (rc=1): junk");
        // (5) 보존 목록은 기록 순서가 아니라 브랜치 이름 순이다.
        for branch in ["t9", "t5"] {
            home.git(&home.bare, &["branch", branch, &fork]);
            record_preserved_branch(&bare, &FIXED_CLOCK, branch, SLOT, BRANCH_REASON_UNMERGED).unwrap();
        }
        let rows: Vec<(String, Option<String>, Option<u64>)> =
            preserved_branches(&ctx).unwrap().into_iter().map(|row| (row.name, row.parent, row.unmerged)).collect();
        assert_eq!(rows, [("t5".to_string(), None, None), ("t9".to_string(), None, None)], "부모 기록이 없으면 합쳐지지 않은 수도 None");
        // 보존 기록 세 키 가운데 일부만 있으면 기록 손상이다.
        home.git(&home.bare, &["branch", "t7", &fork]);
        home.git(&home.bare, &["config", "branch.t7.pm-slot", SLOT]);
        let error = preserved_branches(&ctx).unwrap_err();
        assert_eq!(error.to_string(), "repo 'R' 브랜치 't7' 보존 기록 손상 — pm-preserved-at, pm-preserved-reason 가 없다");
        // (6) 끝 커밋 조회의 종료 코드 0 과 빈 표준 출력은 오류다.
        let empty = ScriptedGit::new().answer(&tip_query, || ok(0, "", ""));
        let error = branch_tip(&SlotGit::new(&empty, &home.env, &home.bare).unwrap(), "x", false).unwrap_err();
        assert_eq!(error.to_string(), "브랜치 'x' 끝 커밋 조회 실패 — `git rev-parse --verify` (rc=0): ");
    }

    #[test]
    fn parent_ref_single_side_default_branch_and_config_write_failures() {
        // F-009 민감도에서 살아남은 조건: 비교 ref 한쪽만 있음, 공용 기본 브랜치 조회의 빈 출력·종료 코드, 설정 쓰기 실패, upstream
        // 해소 실패(K6). 기대값은 Python `branch_store` 의 값과 글.
        let home = SlotHome::bare_only();
        let refs = |origin: i32, local: i32| {
            ScriptedGit::new()
                .answer(&["show-ref", "--verify", "--quiet", "refs/remotes/origin/p"], move || ok(origin, "", ""))
                .answer(&["show-ref", "--verify", "--quiet", "refs/heads/p"], move || ok(local, "", ""))
        };
        for (origin, local, expected) in [(0, 1, Some("origin/p")), (1, 0, Some("p")), (1, 1, None)] {
            let git = refs(origin, local);
            assert_eq!(parent_ref(&SlotGit::new(&git, &home.env, &home.bare).unwrap(), "p").unwrap().as_deref(), expected);
        }
        let common = |code: i32, stdout: &'static str| ScriptedGit::new().answer(&["rev-parse", "--git-common-dir"], move || ok(code, stdout, ""));
        let empty = common(0, "\n");
        let error = shared_default_branch(&SlotGit::new(&empty, &home.env, &home.bare).unwrap()).unwrap_err();
        assert_eq!(error.to_string(), "`git rev-parse --git-common-dir` 실패 (rc=0):  — 공용 저장소 기본 브랜치를 읽지 못해 브랜치를 지우지 않았다.");
        let failing_head = common(0, ".\n")
            .answer(&["--git-dir", ".", "rev-parse", "--symbolic-full-name", "HEAD"], || ok(128, "refs/heads/main\n", ""));
        let error = shared_default_branch(&SlotGit::new(&failing_head, &home.env, &home.bare).unwrap()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "`git --git-dir . rev-parse --symbolic-full-name HEAD` 실패 (rc=128): refs/heads/main — 공용 저장소 기본 브랜치를 읽지 못해 브랜치를 지우지 않았다."
        );
        let write = ScriptedGit::new().answer(&["config", "branch.t.pm-parent", "main"], || ok(1, "", "error: x\n"));
        let error = record_branch_parent(&SlotGit::new(&write, &home.env, &home.bare).unwrap(), "t", "main", "abc").unwrap_err();
        assert_eq!(error.type_name(), "BranchParentError");
        assert_eq!(error.to_string(), "브랜치 't' 부모 기록 쓰기 실패 — `git config branch.t.pm-parent main` (rc=1): error: x");
        assert_eq!(write.count(&["config", "branch.t.pm-fork", "abc"]), 0, "첫 키 실패 뒤 멈춘다");
        let upstream = ScriptedGit::new().answer(&["rev-parse", "--abbrev-ref", "t@{upstream}"], || ok(128, "origin/main\n", ""));
        let protected = ["main".to_string()];
        assert_eq!(branch_protected_upstream(&SlotGit::new(&upstream, &home.env, &home.bare).unwrap(), "t", &protected).unwrap(), None);
    }

    #[test]
    fn parent_ref_rev_list_failure_and_show_ref_failure() {
        // 12.2절 24: 둘 다 있는데 수 비교가 실패하면 BranchParentError. F10: show-ref 의 0·1 밖은 엔진 오류. F7: 다른 작업 폴더가
        // 쥐었는지 보는 목록 조회의 실패는 판정 생략(None)이 아니라 엔진 오류.
        let home = SlotHome::bare_only();
        let git = ScriptedGit::new()
            .answer(&["worktree", "list", "--porcelain"], || ok(128, "", "fatal: not a git repository\n"))
            .answer(&["show-ref", "--verify", "--quiet", "refs/remotes/origin/main"], || ok(0, "", ""))
            .answer(&["show-ref", "--verify", "--quiet", "refs/heads/main"], || ok(0, "", ""))
            .answer(&["rev-list", "--left-right", "--count", "origin/main...main"], || ok(128, "", "fatal: bad revision\n"))
            .answer(&["show-ref", "--verify", "--quiet", "refs/heads/odd"], || ok(128, "", "fatal: x\n"));
        let slot_git = SlotGit::new(&git, &home.env, &home.slot).unwrap();
        let error = parent_ref(&slot_git, "main").unwrap_err();
        assert_eq!(error.type_name(), "BranchParentError");
        assert_eq!(error.to_string(), "`git rev-list --left-right --count origin/main...main` 실패 (rc=128): fatal: bad revision");
        assert_eq!(local_branch_exists(&slot_git, "odd").unwrap_err().type_name(), "명령 실패");
        let held = branch_checked_out_elsewhere(&home.home, &slot_git, "main", SLOT).unwrap_err();
        assert_eq!(held.type_name(), "명령 실패");
    }

    #[test]
    fn read_branch_parent_reads_records_once_and_config_errors_raise() {
        // 12.2절 27·28: 설정 한 번 읽기, 마지막 값, 점·대문자 이름 그대로, 하나만 있으면 손상, rc 1 은 기록 없음, rc 128 은 오류.
        let home = SlotHome::bare_only();
        let expected = ["config", "--get-regexp", r"^branch\..*\.pm-(parent|fork)$"];
        let read = |code: i32, stdout: &'static str, branch: &str| {
            let git = ScriptedGit::new().answer(&expected, move || ok(code, stdout, ""));
            let result = read_branch_parent(&SlotGit::new(&git, &home.env, &home.slot).unwrap(), branch);
            assert_eq!(git.calls.borrow().len(), 1);
            result
        };
        let both = "branch.Feat.Dot.v1.pm-parent main\nbranch.Feat.Dot.v1.pm-fork abc123\nbranch.other.pm-parent Feat.Dot.v1\nbranch.other.pm-fork def456\n";
        assert_eq!(read(0, both, "Feat.Dot.v1").unwrap(), Some(ParentRecord { name: "main".into(), fork: Some("abc123".into()) }));
        assert_eq!(read(1, "", "feat").unwrap(), None);
        let half = read(0, "branch.feat.pm-parent main\n", "feat").unwrap_err();
        assert_eq!(half.to_string(), "브랜치 'feat' 부모 기록 손상 — `pm-parent`='main'·`pm-fork`=None 중 하나만 있다");
        let twice = "branch.feat.pm-parent a\nbranch.feat.pm-parent b\nbranch.feat.pm-fork c\n";
        assert_eq!(read(0, twice, "feat").unwrap().unwrap().name, "b");
        let broken = ScriptedGit::new().answer(&expected, || ok(128, "", "fatal: bad config file\n"));
        let slot_git = SlotGit::new(&broken, &home.env, &home.slot).unwrap();
        assert_eq!(read_branch_parent(&slot_git, "feat").unwrap_err().type_name(), "BranchParentError");
        assert_eq!(branch_children(&slot_git, "feat").unwrap_err().type_name(), "BranchParentError");
    }

    #[test]
    fn resolve_base_commit_uses_rev_parse_verify() {
        // 12.2절 40·41: `rev-parse --verify <ref>^{commit}` 의 커밋, 해소 불가(0 아님)는 None(K5), 슬롯 폴더가 없으면 None.
        let home = SlotHome::bare_only();
        std::fs::create_dir_all(&home.slot).unwrap();
        let (out, _) = home.out();
        let git = ScriptedGit::new()
            .answer(&["rev-parse", "--verify", "origin/main^{commit}"], || ok(0, "aaa\n", "warning: refname 'main' is ambiguous.\n"))
            .answer(&["rev-parse", "--verify", "nope^{commit}"], || ok(128, "", "fatal: Needed a single revision\n"));
        let ctx = home.ctx(&git, &out);
        assert_eq!(resolve_base_commit(&ctx, SLOT, "origin/main").unwrap().as_deref(), Some("aaa"), "D1: 표준 출력만");
        assert_eq!(resolve_base_commit(&ctx, SLOT, "nope").unwrap(), None);
        assert_eq!(resolve_base_commit(&ctx, "work/R_9", "origin/main").unwrap(), None);
        assert_eq!(git.calls.borrow().len(), 2);
    }

    /// D1: 태그와 브랜치 이름이 같아 git 이 rc 0 에 표준 오류 경고를 내도 값은 표준 출력에서 읽는다(Python 결함 둘의 재현 자리).
    #[test]
    fn stderr_warnings_do_not_leak_into_values() {
        let home = SlotHome::new();
        home.git(&home.slot, &["tag", "main"]);
        let real = RealGit::new(&home.env).unwrap();
        let (out, _) = home.out();
        let ctx = home.ctx(&real, &out);
        let tip = home.sha(&home.bare, "refs/heads/main");
        assert_eq!(resolve_base_commit(&ctx, SLOT, "main").unwrap(), Some(tip), "기준 커밋은 한 줄");
        let slot = SlotGit::new(&real, &home.env, &home.slot).unwrap();
        let warned = real.run(&home.slot, &["rev-list", "--left-right", "--count", "origin/main...main"], &[], None).unwrap();
        assert!(warned.stderr.contains("ambiguous"), "전제: git 이 경고를 낸다: {warned:?}");
        assert_eq!(parent_ref(&slot, "main").unwrap().as_deref(), Some("origin/main"), "rc 0 을 실패로 보지 않는다");
    }

    #[test]
    fn slot_parent_status_readonly_uses_lease_base() {
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let slot = SlotGit::new(&real, &home.env, &home.slot).unwrap();
        let lease = |git: Option<&str>| Lease {
            slot: SLOT.into(),
            repo: "R".into(),
            session: String::new(),
            started: "t".into(),
            state: "leased".into(),
            git: git.map(|text| pm_pycompat::pyjson::loads(text).unwrap()),
            role: LEASE_ROLE_READONLY.into(),
            bound: false,
            verify: None,
            editing: Vec::new(),
            waiting: Vec::new(),
            extra: Vec::new(),
        };
        let mut shared = SharedLookups::default();
        let readonly = lease(Some(r#"{"base": {"branch": "main", "commit": "c0"}}"#));
        let status = slot_parent_status(&slot, None, Some(&readonly), &mut shared).unwrap().unwrap();
        assert_eq!((status.name.as_str(), &status.fork, status.reference.as_deref()), ("main", &JValue::Str("c0".into()), Some("origin/main")));
        assert_eq!(slot_parent_status(&slot, None, Some(&lease(None)), &mut shared).unwrap(), None);
        assert_eq!(slot_parent_status(&slot, None, Some(&lease(Some(r#"{"base": {"branch": ""}}"#))), &mut shared).unwrap(), None);
        let odd = lease(Some(r#"{"base": {"branch": 5}}"#));
        assert_eq!(slot_parent_status(&slot, None, Some(&odd), &mut shared).unwrap_err().type_name(), "형식 오류");
        assert_eq!(slot_parent_status(&slot, None, None, &mut shared).unwrap(), None);
    }

    /// 리뷰 F-001: 부모 이름(부모 기록·`task branch` 인자)과 기준 ref 가 `-` 로 시작하면 `show-ref`·`rev-list`·`rev-parse` 를 부르기
    /// 전에 엔진 오류(대본에 없는 git 호출은 시험 실패). 바른 값의 인자는 그대로다(`resolve_base_commit_uses_rev_parse_verify`,
    /// `parent_ref_single_side_default_branch_and_config_write_failures`).
    #[test]
    fn option_like_parent_and_base_never_reach_git() {
        let home = SlotHome::bare_only();
        std::fs::create_dir_all(&home.slot).unwrap();
        let (out, _) = home.out();
        let git = ScriptedGit::new();
        let slot_git = SlotGit::new(&git, &home.env, &home.slot).unwrap();
        assert_eq!(resolve_parent_ref(&slot_git, "--exec=x").unwrap_err().type_name(), "값 오류");
        assert_eq!(parent_ref(&slot_git, "-p").unwrap_err().type_name(), "값 오류");
        let ctx = home.ctx(&git, &out);
        assert_eq!(resolve_base_commit(&ctx, SLOT, "--output=x").unwrap_err().type_name(), "값 오류");
        assert!(git.calls.borrow().is_empty());
    }
}
