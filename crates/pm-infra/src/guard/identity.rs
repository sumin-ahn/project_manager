//! 대상 저장소의 정체 (Python `app/engine_guard.py` 의 `_git_target_repo_identity`·`_dangerous_cross_repo_pathspecs`,
//! `infra/worktree_paths.py` 의 `_registered_slot_paths`, `infra/lease_store.py` 의 `_record_registration`).
//!
//! 판정에 쓰는 기록(대여 기록)과 경로 조회는 엄격히 읽는다. 없는 기록·없는 경로만 "없음" 이고 그 밖의 실패는 엔진 오류다(Python
//! 판은 빈 목록·거짓으로 바꿔 보호가 꺼졌다, D2·D3). `.git` 없는 대여 슬롯 폴더 안을 대상으로는 git 을 부르지 않는다(D7).

use super::{exists, is_symlink, Guard};
use crate::git::{is_linked_worktree, repo_root, shared_repository_root};
use crate::lease_store::{load_lease_rows, repo_slot_numbers, LeaseReadError};
use crate::paths::{display, has_area_registry, home_at, leases_file, pm_home_declaration, resolve_lenient, PathError};
use pm_core::exit::{EngineError, PmError};
use pm_core::git_policy::{Identity, TARGET_REPO_DENY_ROOTS};
use pm_core::home::Home;
use pm_pycompat::pyjson::JValue;
use std::path::{Component, Path, PathBuf};

const WORK_DIRNAME: &str = "work";
const GIT_MARKER: &str = ".git";
/// pathspec 마법 머리.
const TOP_MAGIC: &str = ":(top)";
const TOP_SHORT_MAGIC: &str = ":/";
const MAGIC_PREFIX: &str = ":(";
const GLOB_CHARS: [char; 3] = ['*', '?', '['];

/// 정체 판정 결과 — (정체, git 뿌리, 소유 PM 홈).
pub(crate) type RepoIdentity = (Identity, Option<PathBuf>, Option<PathBuf>);

fn path_error(error: PathError) -> EngineError {
    match error {
        PathError::Engine(error) => error,
        PathError::PmHome(crate::paths::PmHomeResolutionError(text)) => EngineError::new("PmHomeResolutionError", text),
        PathError::TargetRepo(crate::paths::TargetRepoResolutionError(text)) => EngineError::new("TargetRepoResolutionError", text),
    }
}

fn slot_op_error(error: crate::worktree_pool::SlotOpError) -> EngineError {
    match error {
        crate::worktree_pool::SlotOpError::Pm(PmError::Engine(error)) => error,
        crate::worktree_pool::SlotOpError::Pm(PmError::Reject(text)) => EngineError::new("RuntimeError", text),
        crate::worktree_pool::SlotOpError::Refused(refusal) => EngineError::new("RuntimeError", format!("{refusal:?}")),
    }
}

/// `_record_registration(home, target)` — PM 홈 대여 기록의 어느 행 `slot` 이 `target`(실경로)으로 풀리는가. 기록이 없으면 거짓,
/// 깨진 기록·객체가 아닌 행·글이 아니거나 빈 `slot` 은 엔진 오류(Python 판은 거짓).
fn record_registration(home: &Home, target: &Path) -> Result<bool, EngineError> {
    let records = leases_file(home);
    let Some(rows) = load_lease_rows(&records)? else { return Ok(false) };
    let target = resolve_lenient(target)?;
    for (index, row) in rows.iter().enumerate() {
        let shown = display(&records);
        let JValue::Obj(_) = row else {
            return Err(LeaseReadError::Format { path: shown, detail: format!("leases[{index}] 이 객체가 아니다") }.into());
        };
        let Some(slot) = row.get("slot").and_then(JValue::as_str).filter(|slot| !slot.is_empty()) else {
            return Err(LeaseReadError::Format { path: shown, detail: format!("leases[{index}] 의 slot 이 비지 않은 글이 아니다") }.into());
        };
        if resolve_lenient(&home.root.join(slot))? == target {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `_registered_slot_paths(home)` — 대여 기록의 활성 행이 `work/<repo>_<N>` 으로 가리키고, 링크가 아니고, `work` 바로 아래
/// 폴더이고, `.git` 이 있고(없으면 git 을 부르지 않고 뺀다, PM 판단 3), linked worktree 이고, 행의 `slot` 이 그 경로로 풀리는
/// 폴더들(처음 나온 차례).
pub(crate) fn registered_slot_paths(git: &dyn crate::git::GitRunner, home: &Home) -> Result<Vec<PathBuf>, EngineError> {
    let records = leases_file(home);
    let Some(rows) = load_lease_rows(&records)? else { return Ok(Vec::new()) };
    let mut repos: Vec<String> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let JValue::Obj(_) = row else {
            return Err(LeaseReadError::Format { path: display(&records), detail: format!("leases[{index}] 이 객체가 아니다") }.into());
        };
        if let Some(repo) = row.get("repo").and_then(JValue::as_str).filter(|repo| !repo.is_empty()) {
            if !repos.iter().any(|seen| seen == repo) {
                repos.push(repo.to_string());
            }
        }
    }
    repos.sort();
    let lexical_work = home.root.join(WORK_DIRNAME);
    let work = resolve_lenient(&lexical_work)?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for repo in repos {
        for number in repo_slot_numbers(&repo, &records)?.unwrap_or_default() {
            let lexical = lexical_work.join(format!("{repo}_{number}"));
            if is_symlink(&lexical_work)? || is_symlink(&lexical)? {
                continue;
            }
            let path = resolve_lenient(&lexical)?;
            let Ok(relative) = path.strip_prefix(&work) else { continue };
            if relative.components().count() != 1 || !crate::fs::is_dir(&path)? {
                continue;
            }
            if !exists(&path.join(GIT_MARKER))? {
                continue;
            }
            if !is_linked_worktree(git, &path)? || !record_registration(home, &path)? {
                continue;
            }
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

/// Python `PurePath.as_posix()` 의 상대 경로 글.
fn posix_text(path: &Path) -> String {
    path.components().filter_map(|part| match part {
        Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
        _ => None,
    }).collect::<Vec<_>>().join("/")
}

impl Guard<'_> {
    /// `_git_target_repo_identity(target)` — `.git` 선언으로 정한 (정체, git 뿌리, 소유 PM 홈). 선언이 자기 자신이고 저장소
    /// 등록부가 있으면 `pm-home`, PM 홈이 만든 linked worktree 를 선언하지 않으면 `foreign`. `target` 이 `.git` 없는 대여 슬롯
    /// 폴더 안이면 git 을 부르지 않고 엔진 오류다.
    pub(crate) fn target_repo_identity(&self, target: &Path) -> Result<RepoIdentity, EngineError> {
        crate::worktree_pool::slot_worktree_at(target).map_err(slot_op_error)?;
        let git = self.ctx.git;
        let Some(root) = repo_root(git, target)? else {
            return Ok(match shared_repository_root(git, target)? {
                Some(shared) => {
                    let home = shared.parent().and_then(Path::parent).map(Path::to_path_buf);
                    (Identity::SharedRepo, Some(shared), home)
                }
                None => (Identity::NonRepo, None, None),
            });
        };
        let Some(pm_home) = pm_home_declaration(&root).map_err(path_error)? else { return Ok((Identity::Foreign, Some(root), None)) };
        if pm_home == root {
            return Ok(if has_area_registry(&root)? { (Identity::PmHome, Some(root.clone()), Some(root)) } else { (Identity::Foreign, Some(root), None) });
        }
        let registered = registered_slot_paths(git, &home_at(&pm_home, None, None)?)?;
        let identity = if registered.contains(&root) { Identity::Slot } else { Identity::Worktree };
        Ok((identity, Some(root), Some(pm_home)))
    }

    /// `_dangerous_cross_repo_pathspecs` — PM 홈과 등록 슬롯 양쪽에 실재하는 좁은 코드 뿌리(`tests`·`templates`) pathspec(처음
    /// 나온 차례, 겹침 없음). 없는 경로는 git 이 스스로 실패하므로 거부하지 않는다.
    pub(crate) fn dangerous_cross_repo_pathspecs(
        &self,
        pm_home: &Path,
        repo_root: &Path,
        path_base: &Path,
        pathspecs: &[String],
    ) -> Result<Vec<String>, EngineError> {
        let slots = registered_slot_paths(self.ctx.git, &home_at(pm_home, None, None)?)?;
        if slots.is_empty() {
            return Ok(Vec::new());
        }
        let mut dangerous: Vec<String> = Vec::new();
        for raw in pathspecs {
            if raw.is_empty() || raw.contains(GLOB_CHARS) {
                continue;
            }
            let (literal, top_relative) = if let Some(rest) = raw.strip_prefix(TOP_MAGIC) {
                (rest, true)
            } else if let Some(rest) = raw.strip_prefix(TOP_SHORT_MAGIC) {
                (rest, true)
            } else if raw.starts_with(MAGIC_PREFIX) {
                continue;
            } else {
                (raw.as_str(), false)
            };
            let mut relative = PathBuf::from(literal);
            if relative.is_absolute() {
                match resolve_lenient(&relative)?.strip_prefix(repo_root) {
                    Ok(inside) => relative = inside.to_path_buf(),
                    Err(_) => continue,
                }
            }
            let local = resolve_lenient(&(if top_relative { repo_root } else { path_base }).join(&relative))?;
            let Ok(normalized) = local.strip_prefix(repo_root) else { continue };
            let first = normalized.components().next().map(|part| part.as_os_str().to_string_lossy().into_owned());
            if !first.is_some_and(|first| TARGET_REPO_DENY_ROOTS.contains(&first.as_str())) {
                continue;
            }
            if !exists(&local)? {
                continue;
            }
            let mut in_slot = false;
            for slot in &slots {
                if exists(&slot.join(normalized))? {
                    in_slot = true;
                    break;
                }
            }
            let text = posix_text(normalized);
            if in_slot && !dangerous.contains(&text) {
                dangerous.push(text);
            }
        }
        Ok(dangerous)
    }
}
