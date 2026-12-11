//! Python 3.12 `Path.rglob("*<접미>")` 와 같은 순서의 찾기 (wikilink 검사의 대상 파일 순서).
//!
//! Python 은 찾기를 시작할 폴더 목록을 뿌리, 그리고 `Path.walk()`(부모 먼저, 심볼릭 링크 폴더는 내려가지 않음)가 폴더를
//! 지날 때마다 그 폴더의 하위 폴더들(읽기 순서)로 만든다. 깊이 우선 앞순서가 아니라 "폴더를 지날 때 그 자식 폴더를 한꺼번에"
//! 내놓는 순서다. 폴더마다 읽기 순서대로 이름이 맞는 항목(파일·폴더·링크)을 낸다. 읽기 순서는 `read_dir` 그대로라 같은 파일
//! 시스템이면 Python `scandir` 와 같다. Python 은 읽지 못한 하위 폴더를 조용히 빼지만 여기서는 엔진 오류다(없음은 뺀다).

use crate::fs::{is_absent, is_dir, FsError};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use std::path::{Path, PathBuf};

/// 맞은 항목 — 경로와 (링크를 따라간) 폴더인가.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobHit {
    pub path: PathBuf,
    pub is_dir: bool,
}

/// 폴더의 항목 (이름, 링크를 따라가지 않은 폴더인가) — 읽기 순서. 폴더가 없으면 None.
fn entries(dir: &Path) -> Result<Option<Vec<(String, bool)>>, EngineError> {
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(error) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(FsError::io(error, dir).into()),
    };
    let mut found = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|error| EngineError::from(FsError::io(error, dir)))?;
        let name = entry.file_name().into_string().map_err(|raw| {
            EngineError::new("UnicodeDecodeError", format!("파일 이름이 UTF-8 이 아닙니다: {}", display(&dir.join(raw))))
        })?;
        let walk_dir = entry.file_type().map_err(|error| EngineError::from(FsError::io(error, &dir.join(&name))))?.is_dir();
        found.push((name, walk_dir));
    }
    Ok(Some(found))
}

fn name_matches(name: &str, suffix: &str, os: Os) -> bool {
    match os {
        Os::Windows => name.to_lowercase().ends_with(&suffix.to_lowercase()),
        Os::Other => name.ends_with(suffix),
    }
}

/// `Path(dir).rglob("*" + suffix)`. `dir` 이 폴더가 아니면 빈 목록. `os` 는 이름 대조 규칙(Windows 는 대소문자 무시)이다.
pub fn rglob(dir: &Path, suffix: &str, os: Os) -> Result<Vec<GlobHit>, EngineError> {
    if !is_dir(dir)? {
        return Ok(Vec::new());
    }
    let mut hits = Vec::new();
    // 걷기 스택(마지막이 다음) — Python `Path.walk` 의 `paths`.
    let mut walk: Vec<PathBuf> = vec![dir.to_path_buf()];
    // 찾기를 시작할 폴더 차례.
    let mut select_queue: std::collections::VecDeque<PathBuf> = std::collections::VecDeque::from([dir.to_path_buf()]);
    loop {
        while let Some(start) = select_queue.pop_front() {
            for (name, _) in entries(&start)?.unwrap_or_default() {
                if name_matches(&name, suffix, os) {
                    let path = start.join(&name);
                    hits.push(GlobHit { is_dir: is_dir(&path)?, path });
                }
            }
        }
        let Some(current) = walk.pop() else { break };
        let children: Vec<PathBuf> =
            entries(&current)?.unwrap_or_default().into_iter().filter(|(_, walk_dir)| *walk_dir).map(|(name, _)| current.join(name)).collect();
        select_queue.extend(children.iter().cloned());
        walk.extend(children.into_iter().rev());
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    /// 순서 성질: 뿌리 파일이 먼저, 한 폴더의 자식 폴더 파일들이 손자 폴더 파일보다 먼저(깊이 우선 앞순서·이름 정렬이 아님),
    /// 폴더 이름 `*.md` 도 항목이고, 심볼릭 링크 폴더 안으로는 내려가지 않는다.
    #[test]
    fn rglob_follows_python_walk_order() {
        let d = TempDir::new();
        let root = d.path();
        for dir in ["a/a1", "b", "dir.md"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in ["top.md", "a/x.md", "a/a1/x.md", "b/x.md", "b/note.txt"] {
            std::fs::write(root.join(file), "x").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("a"), root.join("link")).unwrap();
        let hits = rglob(root, ".md", Os::CURRENT).unwrap();
        let rel: Vec<String> = hits.iter().map(|hit| hit.path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")).collect();
        let at = |name: &str| rel.iter().position(|item| item == name).unwrap_or_else(|| panic!("{name} 없음: {rel:?}"));
        assert_eq!(rel.len(), 5, "{rel:?}");
        assert!(at("top.md") < at("a/x.md") && at("dir.md") < at("a/x.md"), "{rel:?}");
        assert!(at("a/a1/x.md") > at("a/x.md") && at("a/a1/x.md") > at("b/x.md"), "{rel:?}");
        assert!(hits[at("dir.md")].is_dir && !hits[at("top.md")].is_dir);
        assert!(!rel.iter().any(|item| item.starts_with("link/")), "{rel:?}");
        assert_eq!(rglob(&root.join("none"), ".md", Os::CURRENT).unwrap(), Vec::new());
    }
}
