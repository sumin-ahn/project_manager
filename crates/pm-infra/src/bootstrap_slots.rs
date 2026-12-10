//! 브랜치 없는 슬롯의 작업 브랜치 안내 (Python `app/bootstrap_slots._fix_branch_*`·`_slot_branch_exists`·`_protected_warning`).
//!
//! 판정만 한다 — 엔진이 브랜치를 만들지 않는다. git 은 `worktree_git._real_git_runner(home.root)` 꼴(`Captured::worktree`)로
//! 부르고 슬롯 폴더는 `-C <슬롯 경로>` 로 묶는다.

use crate::areas_store::{repo_base, repo_protected};
use crate::branch_name::normalize_branch_name;
use crate::env::Env;
use crate::git::{run_captured, Captured, GitRunner};
use crate::paths::{display, slot_path};
use pm_core::bootstrap_rules::{CARD_TOOL_INVOKE, FIX_BRANCH_PREFIX, FIX_BRANCH_SUFFIX_LIMIT};
use pm_core::exit::EngineError;
use pm_core::home::Home;

/// 첫 번호 후보(`task/<이름>-2`).
const FIRST_SUFFIX: u32 = 2;

/// 슬롯에 묶은 git 실행.
struct SlotGit<'a> {
    home: &'a Home,
    git: &'a dyn GitRunner,
    how: Captured,
    slot_dir: String,
}

impl SlotGit<'_> {
    /// `_fix_branch_ref_ok` — 정규화 결과가 원문과 같은 이름만 받는다.
    fn ref_ok(&self, branch: &str) -> Result<bool, EngineError> {
        Ok(normalize_branch_name(self.git, &self.home.root, &self.how, &self.slot_dir, branch)?.as_deref() == Some(branch))
    }

    /// `_slot_branch_exists` — `show-ref --verify --quiet refs/heads/<branch>` 가 0 이면 있다.
    fn branch_exists(&self, branch: &str) -> Result<bool, EngineError> {
        let reference = format!("refs/heads/{branch}");
        let argv = ["-C", self.slot_dir.as_str(), "show-ref", "--verify", "--quiet", reference.as_str()];
        let (code, _) = run_captured(self.git, &self.home.root, &argv, &self.how).map_err(EngineError::from)?;
        Ok(code == 0)
    }
}

/// `_protected_warning` — 보호 목록에 든 브랜치면 그 이름.
fn protected(home: &Home, repo: &str, branch: &str) -> Result<bool, EngineError> {
    Ok(!branch.is_empty() && repo_protected(home, repo)?.iter().any(|name| name == branch))
}

/// `_fix_branch_name` — 보호 목록 밖이고 git 브랜치 이름으로 유효하며 슬롯에 없는 첫 후보. 다 탈락하면 None.
fn fix_branch_name(home: &Home, slot_git: &SlotGit, repo: &str, preferred: &str) -> Result<Option<String>, EngineError> {
    let prefixed = format!("{FIX_BRANCH_PREFIX}{preferred}");
    let mut candidates = vec![preferred.to_string(), prefixed.clone()];
    candidates.extend((FIRST_SUFFIX..=FIX_BRANCH_SUFFIX_LIMIT).map(|n| format!("{prefixed}-{n}")));
    for candidate in candidates {
        if protected(home, repo, &candidate)? || !slot_git.ref_ok(&candidate)? || slot_git.branch_exists(&candidate)? {
            continue;
        }
        return Ok(Some(candidate));
    }
    Ok(None)
}

/// `_fix_branch_command(home, repo, slot, owner)` — 엔진이 브랜치를 만들고 부모를 기록하는 한 줄 명령.
pub fn fix_branch_command(home: &Home, git: &dyn GitRunner, env: &Env, repo: &str, slot: &str, owner: &str) -> Result<String, EngineError> {
    let slot_git = SlotGit { home, git, how: Captured::worktree(env)?, slot_dir: display(&slot_path(home, slot)) };
    let branch = fix_branch_name(home, &slot_git, repo, owner)?;
    let base = repo_base(home, repo)?;
    let command = format!("{CARD_TOOL_INVOKE}/pm_config.py task branch {owner} {slot}");
    let tail = format!(" --from {}", base.as_deref().filter(|b| !b.is_empty()).unwrap_or("<부모-브랜치>"));
    Ok(match branch {
        None => format!(
            "{command} <새-브랜치명>{tail}  (제안 후보 소진 — `{owner}`·`{FIX_BRANCH_PREFIX}{owner}`·`-2`…`-{FIX_BRANCH_SUFFIX_LIMIT}` 가 모두 보호목록/기존 브랜치와 충돌하거나 git 브랜치명으로 부적합합니다. 브랜치명을 직접 지정하세요.)"
        ),
        Some(branch) => format!("{command} {branch}{tail}"),
    })
}
