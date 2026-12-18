//! 프레임워크 임시 폴더 아래 지우기(`pm clean-tmp`, T-1164) — 1차 판정(파일 시스템)과 2차 지우기.
//!
//! 지울 수 있는 곳은 클론(PM 홈 뿌리와 그 슬롯 뿌리) 아래 `.project_manager/.local/tmp/` 의 자손뿐이다. 1차는 모든 인자를 지우지 않고
//! 판정하고, 거절이 하나라도 있으면 아무것도 지우지 않고 거절 글로 끝난다. 2차는 인자 차례로 지우고 첫 실패에서 멈춘다. 슬롯 열거는
//! 가드의 삭제 판정과 같은 정의(`guard::removal::protected_removal_entries` 의 슬롯)를 쓴다. git 은 부르지 않는다.

use crate::fs::{is_absent, FsError};
use crate::guard::removal::protected_removal_entries;
use crate::install_files::{metadata_is_linklike, remove_dest_entry, DestRoot};
use crate::paths::{display_typed, resolve_lenient};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::shell_removal::ProtectedKind;
use pm_core::temp_clean_rules::{is_windows_alias_name, refusal_text, temp_part_starts, TempArgRefusal, TEMP_DIR_PARTS};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// 1차 판정 결과 — 클론 뿌리별 고정 뿌리와 인자 차례의 항목.
pub struct CleanPlan {
    roots: Vec<DestRoot>,
    items: Vec<PlanItem>,
}

/// 인자 하나의 1차 결과.
enum PlanItem {
    /// `roots[root]` 아래 `rel`(`.project_manager/.local/tmp/<나머지>`)을 지운다.
    Remove { root: usize, rel: PathBuf, shown: String },
    /// 지울 것이 없다(없는 경로, 중간 마디가 없거나 폴더가 아님).
    Absent { shown: String },
}

/// 2차에서 인자 하나를 처리한 결과.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cleaned {
    Removed,
    Absent,
}

/// 거절하지 않은 인자 하나의 판정.
enum Judged {
    Absent,
    Remove { root: PathBuf, rel: PathBuf },
}

/// 아는 클론 뿌리 — 홈 뿌리와 그 슬롯 뿌리(`work/<이름>` 가운데 `.git` 이 파일인 것을 푼 값).
fn clone_roots(home: &Home) -> Result<Vec<PathBuf>, EngineError> {
    let mut roots = vec![home.root.clone()];
    for (path, kind) in protected_removal_entries(&home.root)? {
        if kind == ProtectedKind::Slot {
            roots.push(path);
        }
    }
    Ok(roots)
}

/// 두 뿌리가 같은 자리인가. Windows 는 소문자로 접어 비교한다.
fn same_root(known: &Path, resolved: &Path, os: Os) -> bool {
    match os {
        Os::Windows => known.to_string_lossy().to_lowercase() == resolved.to_string_lossy().to_lowercase(),
        Os::Other => known == resolved,
    }
}

/// 링크를 따라가지 않고 본 자리. 없음(`NotFound`·`NotADirectory`)은 None, 그 밖의 OS 오류는 엔진 오류다.
fn entry_metadata(path: &Path) -> Result<Option<std::fs::Metadata>, EngineError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(FsError::io(error, path).into()),
    }
}

/// 절대 경로 하나를 판정 규칙 3~8 로 판정한다(규칙 1·2 는 부르는 쪽).
fn judge(clones: &[PathBuf], path: &Path, os: Os) -> Result<Result<Judged, TempArgRefusal>, EngineError> {
    let components: Vec<Component> = path.components().collect();
    if components.iter().any(|component| matches!(component, Component::ParentDir)) {
        return Ok(Err(TempArgRefusal::ParentPart));
    }
    // (구성 요소 번호, 이름) — 이름 마디만.
    let named: Vec<(usize, &OsStr)> = components
        .iter()
        .enumerate()
        .filter_map(|(index, component)| match component {
            Component::Normal(name) => Some((index, *name)),
            _ => None,
        })
        .collect();
    if named.iter().any(|(_, name)| is_windows_alias_name(name, os)) {
        return Ok(Err(TempArgRefusal::WindowsName));
    }
    let names: Vec<&OsStr> = named.iter().map(|(_, name)| *name).collect();
    for start in temp_part_starts(&names, os) {
        let prefix: PathBuf = components[..named[start].0].iter().collect();
        // 절대가 아닌 앞부분(Windows 드라이브 상대 `C:x` 등)은 클론 뿌리와 맞댈 수 없다.
        if !prefix.is_absolute() {
            continue;
        }
        let resolved = resolve_lenient(&prefix)?;
        let Some(root) = clones.iter().find(|root| same_root(root, &resolved, os)) else { continue };
        let typed = &names[start..];
        let (leaf, middles) = match typed[TEMP_DIR_PARTS.len()..].split_last() {
            Some((leaf, _)) => (*leaf, &typed[..typed.len() - 1]),
            None => return Ok(Err(TempArgRefusal::TempRoot)),
        };
        let mut probe = root.clone();
        for part in middles {
            probe.push(part);
            match entry_metadata(&probe)? {
                Some(metadata) if metadata_is_linklike(&metadata) => return Ok(Err(TempArgRefusal::Link)),
                Some(metadata) if metadata.is_dir() => {}
                Some(_) | None => return Ok(Ok(Judged::Absent)),
            }
        }
        probe.push(leaf);
        return Ok(Ok(match entry_metadata(&probe)? {
            Some(_) => Judged::Remove { root: root.clone(), rel: typed.iter().collect() },
            None => Judged::Absent,
        }));
    }
    Ok(Err(TempArgRefusal::Outside))
}

/// 1차 — 모든 인자를 지우지 않고 판정한다. 거절이 있으면 `PmError::Reject(refusal_text(..))`, OS 오류는 엔진 오류다. 지울 항목이 있는
/// 클론 뿌리는 신원을 고정한다(2차가 그 값으로 연다).
pub fn plan(home: &Home, cwd: &Path, args: &[PathBuf]) -> Result<CleanPlan, PmError> {
    let clones = clone_roots(home)?;
    let mut refused: Vec<(TempArgRefusal, String)> = Vec::new();
    let mut judged: Vec<(Judged, String)> = Vec::new();
    for arg in args {
        let path = cwd.join(arg);
        let shown = display_typed(&path);
        let verdict = if arg.as_os_str().is_empty() { Err(TempArgRefusal::EmptyPath) } else { judge(&clones, &path, Os::CURRENT)? };
        match verdict {
            Err(refusal) => refused.push((refusal, shown)),
            Ok(target) => judged.push((target, shown)),
        }
    }
    if !refused.is_empty() {
        return Err(PmError::Reject(refusal_text(&refused)));
    }
    let mut root_paths: Vec<PathBuf> = Vec::new();
    let mut roots: Vec<DestRoot> = Vec::new();
    let mut items = Vec::new();
    for (verdict, shown) in judged {
        items.push(match verdict {
            Judged::Remove { root, rel } => {
                let index = match root_paths.iter().position(|known| *known == root) {
                    Some(index) => index,
                    None => {
                        roots.push(DestRoot::pin(&root).map_err(EngineError::from)?);
                        root_paths.push(root);
                        roots.len() - 1
                    }
                };
                PlanItem::Remove { root: index, rel, shown }
            }
            Judged::Absent => PlanItem::Absent { shown },
        });
    }
    Ok(CleanPlan { roots, items })
}

/// 2차 — 인자 차례로 지우고 항목마다 결과와 표시 경로를 `report` 에 넘긴다. 첫 실패에서 엔진 오류로 멈춘다(앞 인자는 지워졌고 뒤
/// 인자는 손대지 않는다).
pub fn apply(plan: &CleanPlan, report: &mut dyn FnMut(Cleaned, &str)) -> Result<(), PmError> {
    for item in &plan.items {
        match item {
            PlanItem::Absent { shown } => report(Cleaned::Absent, shown),
            PlanItem::Remove { root, rel, shown } => {
                let removed = remove_dest_entry(&plan.roots[*root], rel).map_err(EngineError::from)?;
                report(if removed { Cleaned::Removed } else { Cleaned::Absent }, shown);
            }
        }
    }
    Ok(())
}
