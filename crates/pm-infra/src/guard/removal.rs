//! 파일 삭제·이동 판정 (Python `app/engine_guard.py` 의 `judge_file_removal`, `app/hooks.py` 의 `_removal_path`·
//! `_protected_removal_entries`·`_nearest_existing_directory`).

use super::{exists, Guard};
use crate::paths::{display, normalize_absolute, resolve_lenient};
use crate::user_home::{expanduser_text, Expansion};
use pm_core::exit::EngineError;
use pm_core::git_policy::{GuardCase, Judgment, Verdict};
use pm_core::platform::Os;
use pm_core::shell_removal::{file_removal_shape, protected_removal_kind, ProtectedKind, RemovalScope};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const WORK_DIRNAME: &str = "work";
const SHARED_DIRNAME: &str = ".repos";
const GIT_MARKER: &str = ".git";
/// 정적으로 풀 수 없는 경로 글자 — 셸 펼침과 glob.
const SPECIAL_CHARS: [char; 5] = ['$', '`', '*', '?', '['];
const EXPANSION_CHARS: [char; 2] = ['$', '`'];

/// `_protected_removal_entries(pm_home)` — `work/` 아래 linked worktree(`.git` 파일이 있는 폴더)와 그 `.git`, 그리고 `.repos/`.
fn protected_removal_entries(pm_home: &Path) -> Result<Vec<(PathBuf, ProtectedKind)>, EngineError> {
    let mut entries = Vec::new();
    for child in slot_children(pm_home)? {
        let root = resolve_lenient(&child)?;
        entries.push((root.clone(), ProtectedKind::Slot));
        entries.push((root.join(GIT_MARKER), ProtectedKind::SlotGit));
    }
    let repos = pm_home.join(SHARED_DIRNAME);
    if crate::fs::is_dir(&repos)? {
        entries.push((resolve_lenient(&repos)?, ProtectedKind::Shared));
    }
    Ok(entries)
}

/// 슬롯 항목 — `work/` 아래 `.git` 이 파일인 `work/<이름>`(풀지 않은 경로, 이름 차례). 가드 열거와 `pm clean-tmp` 의 슬롯 정의다.
pub(crate) fn slot_children(pm_home: &Path) -> Result<Vec<PathBuf>, EngineError> {
    let mut children = Vec::new();
    let work = pm_home.join(WORK_DIRNAME);
    if crate::fs::is_dir(&work)? {
        let mut names = crate::fs::listed_names(&work)?;
        names.sort();
        for name in names {
            let child = work.join(&name);
            if crate::fs::is_file(&child.join(GIT_MARKER))? {
                children.push(child);
            }
        }
    }
    Ok(children)
}

/// `_nearest_existing_directory(path)` — 있는 가장 가까운 조상(그것이 폴더가 아니면 그 부모).
fn nearest_existing_directory(path: &Path) -> Result<PathBuf, EngineError> {
    let mut probe = path.to_path_buf();
    while !exists(&probe)? {
        let Some(parent) = probe.parent() else { break };
        probe = parent.to_path_buf();
    }
    if crate::fs::is_dir(&probe)? {
        return Ok(probe);
    }
    Ok(probe.parent().map(Path::to_path_buf).unwrap_or(probe))
}

impl Guard<'_> {
    /// `os.path.expanduser(token)` — 첫 마디의 `~`·`~user` 만 바꾸고 나머지 글은 그대로 둔다. 홈을 정하지 못하면 글 그대로.
    fn expand_token(&self, token: &str) -> Result<String, EngineError> {
        if !token.starts_with('~') {
            return Ok(token.to_string());
        }
        let separators: &[char] = if Os::CURRENT == Os::Windows { &['/', '\\'] } else { &['/'] };
        let end = token[1..].find(separators).map_or(token.len(), |at| at + 1);
        Ok(match expanduser_text(Os::CURRENT, self.ctx.env, self.site.passwd, &token[..end])? {
            Expansion::Path(home) => format!("{home}{}", &token[end..]),
            Expansion::NoHome => token.to_string(),
        })
    }

    /// `_removal_path(target_repo, token)` — (대상 경로, 그 아래 항목만 지우는지). 정적으로 못 풀면 None. glob 은 앞의 고정 폴더
    /// 아래 항목으로, 셸 변수·명령 치환은 그 앞에 `/` 로 끝난 고정 폴더가 있을 때만 그 폴더 아래 항목으로 본다. 마지막 이름은
    /// 링크를 따라가지 않는다.
    fn removal_path(&self, target_repo: &Path, token: &str, cwd_certain: bool) -> Result<Option<(PathBuf, bool)>, EngineError> {
        let mut value = self.expand_token(token)?;
        let mut contents = false;
        if let Some(at) = value.find(SPECIAL_CHARS) {
            let prefix = &value[..at];
            let special = value[at..].chars().next().expect("찾은 글자");
            if EXPANSION_CHARS.contains(&special) && !prefix.contains('/') {
                return Ok(None);
            }
            let head = prefix.rfind('/').map_or("", |slash| &prefix[..slash]);
            value = if !head.is_empty() {
                head.to_string()
            } else if prefix.starts_with('/') {
                "/".to_string()
            } else {
                ".".to_string()
            };
            contents = true;
        }
        let mut path = PathBuf::from(&value);
        if !path.is_absolute() {
            if !cwd_certain {
                return Ok(None);
            }
            path = target_repo.join(path);
        }
        let normalized = normalize_absolute(&path);
        let (Some(parent), Some(name)) = (normalized.parent(), normalized.file_name()) else { return Ok(Some((normalized, contents))) };
        Ok(Some((resolve_lenient(parent)?.join(name), contents)))
    }

    /// `judge_file_removal(cwd, argv)` — 파일 명령이 슬롯·공용 저장소를 지우거나 옮기면 멈춤 거부, 아니면 None. 보호 경로는 실행
    /// 폴더와 대상 경로 각각의 소유 PM 홈에서 모은다.
    pub(crate) fn judge_file_removal(&self, cwd: &Path, argv: &[String], cwd_certain: bool) -> Result<Option<Judgment>, EngineError> {
        let Some(shape) = file_removal_shape(argv, self.site.os) else { return Ok(None) };
        let target_repo = resolve_lenient(cwd)?;
        let shown = argv.join(" ");
        let (identity, _root, cwd_home) = self.target_repo_identity(&target_repo)?;
        let mut homes: BTreeSet<PathBuf> = cwd_home.into_iter().collect();
        let mut resolved: Vec<(PathBuf, RemovalScope)> = Vec::new();
        for target in &shape.targets {
            let Some((path, contents)) = self.removal_path(&target_repo, &target.token, cwd_certain)? else {
                if !shape.unresolved_is_destructive {
                    continue;
                }
                return Ok(Some(Judgment {
                    verdict: Verdict::Deny,
                    cwd_identity: identity,
                    destructive: true,
                    case: Some(GuardCase::FolderUnknown),
                    reason: format!(
                        "대상 경로를 정적으로 풀 수 없는 파일 {} — `{shown}` (대상 `{}` 이 슬롯·공용 저장소일 수 있음)",
                        shape.verb, target.token
                    ),
                }));
            };
            let scope = if contents && target.scope == RemovalScope::SelfPath { RemovalScope::Contents } else { target.scope };
            let (_, _, target_home) = self.target_repo_identity(&nearest_existing_directory(&path)?)?;
            homes.extend(target_home);
            resolved.push((path, scope));
        }
        let mut entries = Vec::new();
        for home in &homes {
            entries.extend(protected_removal_entries(home)?);
        }
        for (path, scope) in resolved {
            let Some(kind) = protected_removal_kind(&path, scope, &entries, Os::CURRENT) else { continue };
            let (label, case) = kind.form();
            return Ok(Some(Judgment {
                verdict: Verdict::Deny,
                cwd_identity: identity,
                destructive: true,
                case: Some(case),
                reason: format!("{label} {} — `{shown}` 대상={}", shape.verb, display(&path)),
            }));
        }
        Ok(None)
    }
}
