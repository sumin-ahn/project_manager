//! PM 홈 경로 해소 (Python `infra/pm_paths.py`·`domain/home.py` 일부).

use std::path::{Component, Path, PathBuf};

/// 한 실행이 기준으로 삼는 경로 묶음 (`Home`).
#[derive(Debug, Clone, PartialEq)]
pub struct Home {
    pub root: PathBuf,
    pub board_root: PathBuf,
    pub local_dir: PathBuf,
    pub local_conf: PathBuf,
}

/// `_board_root_at`.
pub fn board_root_at(repo: &Path) -> PathBuf {
    let base = repo.join(".project_manager");
    if base.join("board").join("tickets").is_dir() {
        base.join("board")
    } else {
        base.join("wiki")
    }
}

/// `home_at(root, pm_home, board_root)`.
pub fn home_at(root: &Path, pm_home: Option<&Path>, board_root: Option<&Path>) -> Home {
    let pm_dir = pm_home.unwrap_or(root).join(".project_manager");
    Home {
        root: root.to_path_buf(),
        board_root: board_root.map(Path::to_path_buf).unwrap_or_else(|| board_root_at(root)),
        local_dir: pm_dir.join(".local"),
        local_conf: pm_dir.join("local.conf"),
    }
}

pub fn tickets_dir(home: &Home) -> PathBuf {
    home.board_root.join("tickets")
}

pub fn drafts_dir(home: &Home) -> PathBuf {
    tickets_dir(home).join(".drafts")
}

pub fn leases_file(home: &Home) -> PathBuf {
    home.local_dir.join("worktree-leases.json")
}

/// `areas_file` — board/ 분리면 board 안, 아니면 board 루트의 부모.
pub fn areas_file(home: &Home) -> PathBuf {
    let root = &home.board_root;
    if root.file_name().is_some_and(|n| n == "board") && root.join("tickets").is_dir() {
        root.join("areas.md")
    } else {
        root.parent().unwrap_or(root).join("areas.md")
    }
}

/// `_rel_to_repo` — root 아래면 상대 경로, 아니면 그대로.
pub fn rel_to_repo(home: &Home, path: &Path) -> String {
    match path.strip_prefix(&home.root) {
        Ok(rel) => {
            let s = display(rel);
            if s.is_empty() { ".".into() } else { s }
        }
        Err(_) => display(path),
    }
}

/// 경로 표시 — 파이썬 `str(Path)` 와 같은 구분자(Windows 는 `\`).
pub fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `Path.resolve(strict=False)` — 실재하는 앞부분까지 정규화하고 나머지는 이어 붙인다.
/// Windows 의 `\\?\` 접두는 떼어 파이썬 표기와 맞춘다.
pub fn resolve_lenient(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|c| c.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    let mut existing = absolute.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canon) = std::fs::canonicalize(&existing) {
            let mut out = strip_verbatim(canon);
            for part in rest.iter().rev() {
                if part == ".." {
                    out.pop();
                } else if part != "." {
                    out.push(part);
                }
            }
            return out;
        }
        match existing.file_name() {
            Some(name) => {
                rest.push(name.to_os_string());
                existing.pop();
            }
            None => {
                // `..` 로 끝나는 경로 — 구성 요소를 그대로 둔다.
                let mut out = PathBuf::new();
                for c in absolute.components() {
                    match c {
                        Component::ParentDir => {
                            out.pop();
                        }
                        Component::CurDir => {}
                        other => out.push(other.as_os_str()),
                    }
                }
                return out;
            }
        }
    }
}

fn strip_verbatim(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    p
}

/// `PmHomeResolutionError`.
#[derive(Debug, Clone, PartialEq)]
pub struct PmHomeResolutionError(pub String);

/// `_git_common_dir_from_files`.
fn git_common_dir_from_files(repo: &Path) -> Option<PathBuf> {
    let repo = resolve_lenient(repo);
    let dot_git = repo.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let pointer = crate::fs::read_text(&dot_git).ok()?;
        let pointer = pm_pycompat::pyfmt::py_strip(&pointer);
        let target = pointer.strip_prefix("gitdir:")?;
        let target = PathBuf::from(pm_pycompat::pyfmt::py_strip(target));
        if target.is_absolute() { target } else { repo.join(target) }
    } else {
        return None;
    };
    let common_pointer = git_dir.join("commondir");
    if !common_pointer.is_file() {
        return Some(resolve_lenient(&git_dir));
    }
    let raw = crate::fs::read_text(&common_pointer).ok()?;
    let raw = pm_pycompat::pyfmt::py_strip(&raw);
    if raw.is_empty() {
        return None;
    }
    let common = PathBuf::from(raw);
    Some(resolve_lenient(&if common.is_absolute() { common } else { git_dir.join(common) }))
}

/// `_pm_home_from_common_dir`.
fn pm_home_from_common_dir(common: &Path) -> Option<PathBuf> {
    let name = common.file_name()?.to_string_lossy();
    if name == ".git" {
        return common.parent().map(Path::to_path_buf);
    }
    let parent = common.parent()?;
    if common.extension().is_some_and(|e| e == "git") && parent.file_name().is_some_and(|n| n == ".repos") {
        return parent.parent().map(Path::to_path_buf);
    }
    None
}

/// `owning_pm_home` — 대상 저장소 `.git` 선언이 지목하는 소유 PM 홈.
pub fn owning_pm_home(target_repo: &Path) -> Result<PathBuf, PmHomeResolutionError> {
    let target = resolve_lenient(target_repo);
    if !target.join(".git").is_file() {
        return Ok(target);
    }
    let Some(common) = git_common_dir_from_files(&target) else {
        return Err(PmHomeResolutionError(format!(
            "{}: `.git` 포인터에서 공용 Git 저장소를 읽지 못했습니다.",
            display(&target)
        )));
    };
    let Some(pm_home) = pm_home_from_common_dir(&common) else {
        return Err(PmHomeResolutionError(format!(
            "{}: 공용 Git 저장소 {} 구성에서 소유 PM 홈을 찾지 못했습니다.",
            display(&target),
            display(&common)
        )));
    };
    let pm_home = resolve_lenient(&pm_home);
    if !pm_home.join(".project_manager").is_dir() {
        return Err(PmHomeResolutionError(format!(
            "{}: 공용 Git 저장소 {} 의 소유 PM 홈을 찾지 못했습니다 — {} 에 .project_manager 가 없습니다.",
            display(&target),
            display(&common),
            display(&pm_home)
        )));
    }
    Ok(pm_home)
}

/// `_has_area_registry`.
pub fn has_area_registry(root: &Path) -> bool {
    areas_file(&home_at(root, None, None)).is_file()
}

/// `_resolve_read_board` — (board 루트, 다른 소유 홈이면 그 홈).
pub fn resolve_read_board(home: &Home) -> Result<(PathBuf, Option<PathBuf>), PmHomeResolutionError> {
    let data_home = owning_pm_home(&home.root)?;
    if data_home == resolve_lenient(&home.root) {
        return Ok((board_root_at(&home.root), None));
    }
    Ok((board_root_at(&data_home), Some(data_home)))
}
