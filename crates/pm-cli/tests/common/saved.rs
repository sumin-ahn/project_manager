//! 한 번 만든 임시 폴더의 사본. 같은 준비를 시험마다 `pm` 과 `git` 으로 다시 하지 않는다.
//!
//! 처음 부른 시험이 실제 명령으로 만들고, 그 폴더를 메모리에 담아 둔 뒤 시험마다 새 임시 폴더에 풀어 준다. 시험들이 폴더를 함께 쓰지 않고, 끝난 뒤
//! 지울 것도 남지 않는다. 파일에 적힌 임시 폴더의 이름은 새 이름으로 바꾼다. 경로를 `\` 로 적었든 `/` 로 적었든 폴더의 이름은 같은 글이다.

use super::Tmp;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

struct SavedFile {
    /// 임시 폴더 기준 경로.
    rel: PathBuf,
    /// 임시 폴더의 이름이 있던 자리마다 끊은 글.
    parts: Vec<Vec<u8>>,
    runs: bool,
}

/// 메모리에 담은 임시 폴더.
struct Saved {
    /// 담을 때의 임시 폴더 이름.
    name: String,
    folders: Vec<PathBuf>,
    files: Vec<SavedFile>,
}

/// 준비 하나. 처음 부를 때 한 번 만든다. 만들다 실패하면 다음 시험이 다시 만든다.
pub struct Stage<T>(OnceLock<(Saved, T)>);

impl<T: Clone> Stage<T> {
    pub const fn new() -> Stage<T> {
        Stage(OnceLock::new())
    }

    /// 준비의 사본을 새 임시 폴더 `tmp` 에 풀어 준다. `build` 는 만든 것과 그 임시 폴더의 뿌리를 돌려준다.
    pub fn copy<K>(&self, tmp: &Tmp, build: impl FnOnce() -> (K, PathBuf, T)) -> T {
        let (saved, value) = self.0.get_or_init(|| {
            let (kept, root, value) = build();
            let saved = Saved::of(&root);
            drop(kept);
            (saved, value)
        });
        saved.put(&tmp.0);
        value.clone()
    }
}

/// 이름으로 찾는 준비. 시험마다 다른 값(사용자 이름 등)이 든 홈을 값마다 하나씩 둔다.
pub fn named(name: String) -> &'static Stage<()> {
    static STAGES: Mutex<BTreeMap<String, &'static Stage<()>>> = Mutex::new(BTreeMap::new());
    STAGES.lock().unwrap().entry(name).or_insert_with(|| Box::leak(Box::new(Stage::new())))
}

/// 사본에 담지 않는 파일: `Tmp::new` 가 두는 시험 설치본, 쓰지 않는 git 훅의 본보기.
fn left_out(root: &Path, path: &Path) -> bool {
    path == super::isolated_install(root) || path.extension().is_some_and(|extension| extension == "sample")
}

fn folder_name(root: &Path) -> String {
    root.file_name().unwrap().to_str().unwrap().to_string()
}

impl Saved {
    fn of(root: &Path) -> Saved {
        let mut saved = Saved { name: folder_name(root), folders: Vec::new(), files: Vec::new() };
        let mut left = vec![root.to_path_buf()];
        while let Some(folder) = left.pop() {
            saved.folders.push(folder.strip_prefix(root).unwrap().to_path_buf());
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                let kind = std::fs::symlink_metadata(&path).unwrap();
                assert!(!kind.file_type().is_symlink(), "링크는 담지 않는다: {}", path.display());
                if kind.is_dir() {
                    left.push(path);
                } else if !left_out(root, &path) {
                    let rel = path.strip_prefix(root).unwrap().to_path_buf();
                    assert!(!rel.to_string_lossy().contains(&saved.name), "이름에 임시 폴더가 든 파일: {}", rel.display());
                    let bytes = match std::fs::read(&path) {
                        Ok(bytes) => bytes,
                        // 시험이 쥔 잠금 파일은 Windows 에서 읽지 못한다. 글이 없는 파일이다.
                        Err(_) if path.extension().is_some_and(|extension| extension == "lock") => Vec::new(),
                        Err(error) => panic!("{}: {error}", path.display()),
                    };
                    let parts = split_at(&bytes, saved.name.as_bytes());
                    saved.files.push(SavedFile { rel, parts, runs: runs(&kind) });
                }
            }
        }
        saved
    }

    fn put(&self, root: &Path) {
        let name = folder_name(root);
        for folder in &self.folders {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let mut programs = Vec::new();
        for file in &self.files {
            let path = root.join(&file.rel);
            let bytes = file.parts.join(name.as_bytes());
            if file.runs {
                programs.push((path, bytes));
                continue;
            }
            // 고친 때는 지금이다. 처음 만든 때를 두면 받은 지 얼마 됐는지를 보는 제품의 판단이 시험이 도는 차례에 따라 달라진다.
            std::fs::write(&path, bytes).unwrap();
        }
        super::fake_exec::write_executables(&programs);
    }
}

#[cfg(unix)]
fn runs(kind: &std::fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&kind.permissions()) & 0o100 != 0
}

#[cfg(not(unix))]
fn runs(_: &std::fs::Metadata) -> bool {
    false
}

/// `bytes` 를 `name` 이 있는 자리마다 끊는다.
fn split_at(bytes: &[u8], name: &[u8]) -> Vec<Vec<u8>> {
    let (mut parts, mut start, mut at) = (Vec::new(), 0, 0);
    while at < bytes.len() {
        if bytes[at] == name[0] && bytes[at..].starts_with(name) {
            parts.push(bytes[start..at].to_vec());
            at += name.len();
            start = at;
        } else {
            at += 1;
        }
    }
    parts.push(bytes[start..].to_vec());
    parts
}
