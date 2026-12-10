//! 링크를 거절하는 대상 쓰기와 홈 안 폴더의 무시 파일 (Python `infra/install_files.py` 의 3단계 몫과
//! `infra/native_agent_card._metadata_is_linklike`).
//!
//! Unix 는 폴더 기술자 기준 열기(`openat` + `O_NOFOLLOW`, `unix_sys`)로 성분마다 링크를 거절한다. Windows 는 성분마다
//! `symlink_metadata` 로 이름 대리 링크(심볼릭 링크·디렉터리 정션)를 거절하고 마지막 이름은 새로 만들기로만 연다. 이 티켓은
//! 만들기 열기 하나만 옮긴다(읽기 열기·`regular_only`·`create_leaf_dir`·루트 신원 대조는 6단계).

use crate::fs::FsError;
use crate::paths::display;
use pm_core::exit::EngineError;
use std::fs::File;
use std::io::Write;
use std::path::{Component, Path};

/// 홈 안 폴더 무시 파일의 내용(Python `DIR_IGNORE_TEXT`).
pub const DIR_IGNORE_TEXT: &str = "*\n";
const IGNORE_FILE_NAME: &str = ".gitignore";
/// 무시 파일을 만들 때의 권한(umask 적용, unix).
const IGNORE_FILE_MODE: u32 = 0o644;
/// 없는 폴더를 만들 때의 권한(Python `os.mkdir` 기본, umask 적용).
#[cfg(unix)]
const NEW_DIR_MODE: u32 = 0o777;
/// Python `UnsafeDestPathError` 의 이름.
const UNSAFE_TYPE_NAME: &str = "UnsafeDestPathError";
/// ENOTDIR 의 거절 사유(Windows 가 폴더 자리의 파일에도 쓴다).
const NOT_A_DIRECTORY_REASON: &str = "경로 컴포넌트가 디렉토리가 아님 — 교체·구조 변경 의심";

/// 대상 쓰기의 실패 — 경로가 안전하지 않아 거절(`UnsafeDestPathError`) 또는 그 밖의 OS 오류.
#[derive(Debug)]
pub enum DestError {
    Unsafe(String),
    Fs(FsError),
}

impl DestError {
    pub fn type_name(&self) -> &'static str {
        match self {
            DestError::Unsafe(_) => UNSAFE_TYPE_NAME,
            DestError::Fs(error) => error.type_name(),
        }
    }
}

impl std::fmt::Display for DestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DestError::Unsafe(message) => f.write_str(message),
            DestError::Fs(error) => write!(f, "{error}"),
        }
    }
}

impl From<DestError> for EngineError {
    fn from(error: DestError) -> Self {
        match error {
            DestError::Unsafe(message) => EngineError::new(UNSAFE_TYPE_NAME, message),
            DestError::Fs(error) => error.into(),
        }
    }
}

/// `_metadata_is_linklike` — 심볼릭 링크이거나 Windows 재분석 지점(정션·클라우드 자리 표시 파일 등).
pub fn metadata_is_linklike(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400; // winnt.h
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

/// `ensure_pool_dir_ignored(dest_root, dirname)` — 폴더가 링크(Windows 재분석 지점 포함)면 아무것도 하지 않고, 없거나 실제
/// 폴더면 `ensure_dir_ignored`. 그 밖의 `lstat` 실패는 오류다.
pub fn ensure_pool_dir_ignored(dest_root: &Path, dirname: &str) -> Result<(), DestError> {
    let folder = dest_root.join(dirname);
    match std::fs::symlink_metadata(&folder) {
        Ok(metadata) if metadata_is_linklike(&metadata) => Ok(()),
        Ok(_) => ensure_dir_ignored(dest_root, dirname),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ensure_dir_ignored(dest_root, dirname),
        Err(error) => Err(DestError::Fs(FsError::io(error, &folder))),
    }
}

/// `ensure_dir_ignored(dest_root, dirname)` — `dirname/.gitignore`(내용 `*`)를 없을 때만 만든다. 이미 무엇이 있으면(끊긴 링크,
/// 폴더, FIFO 포함) 덮지 않는다.
pub fn ensure_dir_ignored(dest_root: &Path, dirname: &str) -> Result<(), DestError> {
    let rel = Path::new(dirname).join(IGNORE_FILE_NAME);
    let Some(mut file) = create_new_nofollow(dest_root, &rel, IGNORE_FILE_MODE, true)? else {
        return Ok(());
    };
    file.write_all(DIR_IGNORE_TEXT.as_bytes())
        .map_err(|error| DestError::Fs(FsError::Io { error, path: None, path2: None }))
}

/// Python `PurePath.as_posix()` — `.` 성분과 겹친 구분자를 버리고 `/` 로 잇는다.
fn posix_text(rel: &Path) -> String {
    let mut text = String::new();
    for component in rel.components() {
        let part = match component {
            Component::Prefix(prefix) => {
                text.push_str(&display(Path::new(prefix.as_os_str())).replace('\\', "/"));
                continue;
            }
            Component::RootDir => {
                text.push('/');
                continue;
            }
            Component::CurDir => continue,
            Component::ParentDir => "..".to_string(),
            Component::Normal(name) => name.to_string_lossy().into_owned(),
        };
        if !text.is_empty() && !text.ends_with('/') {
            text.push('/');
        }
        text.push_str(&part);
    }
    if text.is_empty() { ".".to_string() } else { text }
}

/// 상대 경로의 이름 성분들. 절대 경로·드라이브·루트·`..`·성분 없음은 거절한다(`.` 성분은 버린다).
fn relative_parts(rel: &Path) -> Result<Vec<&std::ffi::OsStr>, DestError> {
    let refused = || DestError::Unsafe(format!("dest 상대경로가 안전하지 않습니다: {}", posix_text(rel)));
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(name) => parts.push(name),
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir | Component::ParentDir => return Err(refused()),
        }
    }
    if parts.is_empty() {
        return Err(refused());
    }
    Ok(parts)
}

fn root_unresolvable(dest_root: &Path) -> DestError {
    DestError::Unsafe(format!("dest 루트를 해소할 수 없습니다: {}", display(dest_root)))
}

fn refusal_text(reason: &str, rel: &Path) -> String {
    format!(
        "계획 검증 뒤 경로를 안전하게 열 수 없습니다({reason}): {} — 저장소 밖 파일을 고치지 않기 위해 이 파일을 건너뜁니다.",
        posix_text(rel)
    )
}

/// `_open_dest_relative_nofollow(dest_root, rel, O_WRONLY|O_CREAT|O_EXCL, mode, create_parents)` — `dest_root/rel` 을 성분마다
/// 링크를 거절하며 새로 만든다. 이름이 이미 있으면 None(Python `FileExistsError`). `create_parents` 면 없는 중간 폴더를 만든다.
pub fn create_new_nofollow(dest_root: &Path, rel: &Path, mode: u32, create_parents: bool) -> Result<Option<File>, DestError> {
    let parts = relative_parts(rel)?;
    platform::create_new(dest_root, rel, &parts, mode, create_parents)
}

#[cfg(unix)]
mod platform {
    use super::*;
    use crate::unix_sys;
    use std::ffi::OsStr;

    /// `_DEST_PATH_REFUSAL_REASONS` — 거절로 볼 OS 오류 번호와 그 번호가 말하는 것.
    fn refusal_reason(error: &std::io::Error) -> Option<&'static str> {
        let number = error.raw_os_error()?;
        Some(if number == unix_sys::ELOOP {
            "symlink 교체 의심"
        } else if number == unix_sys::EMLINK {
            "symlink 교체 의심(일부 BSD 의 O_NOFOLLOW errno)"
        } else if number == unix_sys::ENOTDIR {
            NOT_A_DIRECTORY_REASON
        } else if number == unix_sys::ENXIO {
            "FIFO·디바이스 등 비-일반 파일 — 교체 의심"
        } else {
            return None;
        })
    }

    /// `_raise_dest_path_refusal` — 거절 번호면 `Unsafe`, 아니면 그 OS 오류(경로는 그 성분 이름, Python `exc.filename`).
    fn refusal(rel: &Path, name: &OsStr, error: std::io::Error) -> DestError {
        match refusal_reason(&error) {
            Some(reason) => DestError::Unsafe(refusal_text(reason, rel)),
            None => DestError::Fs(FsError::io(error, Path::new(name))),
        }
    }

    pub(super) fn create_new(
        dest_root: &Path,
        rel: &Path,
        parts: &[&OsStr],
        mode: u32,
        create_parents: bool,
    ) -> Result<Option<File>, DestError> {
        // 뿌리 자신의 링크는 따라간다(Python 은 `resolve(strict=True)` 뒤 연다). 어떤 실패든 뿌리 글이다.
        let mut current = unix_sys::open_dir(dest_root).map_err(|_| root_unresolvable(dest_root))?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        for &name in parents {
            let next = match unix_sys::open_dir_at(&current, name) {
                Ok(next) => next,
                Err(error) if create_parents && error.kind() == std::io::ErrorKind::NotFound => {
                    match unix_sys::mkdir_at(&current, name, NEW_DIR_MODE) {
                        // 경쟁 생성은 아래 다시 열기가 판정한다(링크가 먼저 차지했으면 거절).
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(DestError::Fs(FsError::io(error, Path::new(name)))),
                    }
                    unix_sys::open_dir_at(&current, name).map_err(|error| refusal(rel, name, error))?
                }
                Err(error) => return Err(refusal(rel, name, error)),
            };
            current = next;
        }
        match unix_sys::create_new_file_at(&current, leaf, mode) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
            Err(error) => Err(refusal(rel, leaf, error)),
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::OsStr;

    /// 성분마다 `symlink_metadata` 로 본다. 이름 대리 링크(`is_symlink`: 심볼릭 링크·정션)는 거절하고, 폴더가 아니면 ENOTDIR
    /// 사유로 거절한다. 판정은 재분석 지점 속성이 아니라 `is_symlink` 다(클라우드 자리 표시 폴더를 링크로 거절하지 않는다).
    pub(super) fn create_new(
        dest_root: &Path,
        rel: &Path,
        parts: &[&OsStr],
        mode: u32,
        create_parents: bool,
    ) -> Result<Option<File>, DestError> {
        let _unused_on_this_platform = mode;
        match crate::fs::is_dir(dest_root) {
            Ok(true) => {}
            Ok(false) | Err(_) => return Err(root_unresolvable(dest_root)),
        }
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let mut current = dest_root.to_path_buf();
        for &name in parents {
            current.push(name);
            let mut created = false;
            loop {
                match std::fs::symlink_metadata(&current) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(DestError::Unsafe(format!(
                            "경로가 안전하지 않습니다(symlink·조상 symlink·repo 밖): {}",
                            posix_text(rel)
                        )));
                    }
                    Ok(metadata) if !metadata.is_dir() => {
                        return Err(DestError::Unsafe(refusal_text(NOT_A_DIRECTORY_REASON, rel)));
                    }
                    Ok(_) => break,
                    Err(error) if create_parents && !created && error.kind() == std::io::ErrorKind::NotFound => {
                        // 경쟁 생성은 다시 본 판정이 가른다.
                        match std::fs::create_dir(&current) {
                            Ok(()) => {}
                            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                            Err(error) => return Err(DestError::Fs(FsError::io(error, &current))),
                        }
                        created = true;
                    }
                    Err(error) => return Err(DestError::Fs(FsError::io(error, &current))),
                }
            }
        }
        let target = current.join(leaf);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
            Err(error) => Err(DestError::Fs(FsError::io(error, &target))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    const OUTSIDE_TEXT: &str = "밖 파일\n";

    fn read(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap()
    }

    #[test]
    fn writes_ignore_file_once_and_creates_missing_folders() {
        let d = TempDir::new();
        let root = d.path();
        std::fs::create_dir(root.join("work")).unwrap();
        ensure_pool_dir_ignored(root, "work").unwrap();
        assert_eq!(read(&root.join("work/.gitignore")), b"*\n");
        std::fs::write(root.join("work/.gitignore"), b"keep\n").unwrap();
        ensure_pool_dir_ignored(root, "work").unwrap();
        assert_eq!(read(&root.join("work/.gitignore")), b"keep\n", "있는 무시 파일은 덮지 않는다");
        ensure_pool_dir_ignored(root, ".repos").unwrap();
        assert_eq!(read(&root.join(".repos/.gitignore")), b"*\n");
        // 이름 `''`·`.` 은 뿌리의 무시 파일, `a/b` 는 중간 폴더까지 만든다(pathlib 과 같다).
        let named = root.join("named");
        std::fs::create_dir(&named).unwrap();
        ensure_dir_ignored(&named, "").unwrap();
        assert_eq!(read(&named.join(".gitignore")), b"*\n");
        std::fs::remove_file(named.join(".gitignore")).unwrap();
        ensure_dir_ignored(&named, ".").unwrap();
        assert_eq!(read(&named.join(".gitignore")), b"*\n");
        ensure_dir_ignored(&named, "a/b").unwrap();
        assert_eq!(read(&named.join("a/b/.gitignore")), b"*\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
            let probe = root.join("umask-probe");
            std::os::unix::fs::OpenOptionsExt::mode(std::fs::OpenOptions::new().write(true).create_new(true), 0o777)
                .open(&probe)
                .unwrap();
            let umask = !mode(&probe) & 0o777;
            assert_eq!(mode(&root.join("work/.gitignore")) & 0o777, 0o644 & !umask, "무시 파일 권한");
        }
    }

    /// 절대 경로·뿌리·`..`·드라이브는 폴더 기술자를 무시하고 열리므로 입구에서 거절한다(test_notation_install_safety 옮김).
    #[test]
    fn unsafe_relative_paths_are_refused_before_any_open() {
        let d = TempDir::new();
        let dest = d.path().join("inst");
        std::fs::create_dir(&dest).unwrap();
        let outside = d.path().join("outside.md");
        std::fs::write(&outside, OUTSIDE_TEXT).unwrap();
        let anchor = outside.ancestors().last().unwrap().to_path_buf();
        for bad in [outside.clone(), anchor, d.path().join("x/../outside.md"), Path::new("../outside.md").to_path_buf()] {
            let error = create_new_nofollow(&dest, &bad, 0o644, false).unwrap_err();
            assert_eq!(error.type_name(), "UnsafeDestPathError", "{bad:?}");
            assert!(error.to_string().starts_with("dest 상대경로가 안전하지 않습니다: "), "{error}");
        }
        assert_eq!(ensure_dir_ignored(&dest, "..").unwrap_err().to_string(), "dest 상대경로가 안전하지 않습니다: ../.gitignore");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), OUTSIDE_TEXT);
        // 뿌리가 없거나 파일이면 뿌리 글이다.
        for root in [d.path().join("absent"), outside.clone()] {
            let error = ensure_dir_ignored(&root, "work").unwrap_err();
            assert_eq!(error.to_string(), format!("dest 루트를 해소할 수 없습니다: {}", display(&root)));
        }
    }

    /// 쓰기 금지 폴더가 그 안의 만들기를 막는가(root 로 도는 unix 는 막지 않는다). 막지 않으면 권한 시험이 아무것도 보지
    /// 못하므로 실패로 끝낸다.
    #[cfg(unix)]
    fn assert_permissions_are_enforced(scratch: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let probe = scratch.join("enforce-probe");
        std::fs::create_dir(&probe).unwrap();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o500)).unwrap();
        let created = std::fs::write(probe.join("x"), b"");
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(created.is_err(), "권한이 만들기를 막지 않는 환경이다(root 등) — 권한 시험이 아무것도 보지 못한다");
    }

    #[cfg(unix)]
    #[test]
    fn unix_links_are_skipped_or_refused_and_nothing_is_written_outside() {
        let d = TempDir::new();
        let root = d.path().join("home");
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("work")).unwrap();
        ensure_pool_dir_ignored(&root, "work").unwrap();
        assert!(!outside.join(".gitignore").exists(), "링크 폴더는 건너뛴다");
        let not_a_directory = refusal_text(NOT_A_DIRECTORY_REASON, Path::new("work/.gitignore"));
        assert_eq!(ensure_dir_ignored(&root, "work").unwrap_err().to_string(), not_a_directory);
        assert!(!outside.join(".gitignore").exists());
        // 끊긴 링크 폴더와 폴더 자리의 파일도 거절한다.
        std::os::unix::fs::symlink(d.path().join("nowhere"), root.join("dangling")).unwrap();
        let error = ensure_dir_ignored(&root, "dangling").unwrap_err();
        assert_eq!(error.to_string(), refusal_text(NOT_A_DIRECTORY_REASON, Path::new("dangling/.gitignore")));
        assert!(!d.path().join("nowhere").exists());
        std::fs::write(root.join("file"), b"x").unwrap();
        assert_eq!(error.type_name(), "UnsafeDestPathError");
        assert!(ensure_pool_dir_ignored(&root, "file").unwrap_err().to_string().contains(NOT_A_DIRECTORY_REASON));
        // 조상 링크(test_notation_install_safety 옮김): 링크 너머에 파일이 생기지 않는다.
        std::fs::write(outside.join("doc.md"), OUTSIDE_TEXT).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("wiki")).unwrap();
        let error = create_new_nofollow(&root, Path::new("wiki/new.md"), 0o644, false).unwrap_err();
        assert_eq!(error.type_name(), "UnsafeDestPathError");
        let error = create_new_nofollow(&root, Path::new("wiki/sub/new.md"), 0o644, true).unwrap_err();
        assert_eq!(error.type_name(), "UnsafeDestPathError");
        assert!(!outside.join("new.md").exists() && !outside.join("sub").exists());
        assert_eq!(std::fs::read_to_string(outside.join("doc.md")).unwrap(), OUTSIDE_TEXT);
        // 무시 파일 자리의 끊긴 링크·폴더·FIFO 는 있음으로 본다(대상을 만들지 않는다).
        for (name, make) in [("leaf-link", 0), ("leaf-dir", 1), ("leaf-fifo", 2)] {
            let folder = root.join(name);
            std::fs::create_dir(&folder).unwrap();
            let leaf = folder.join(".gitignore");
            match make {
                0 => std::os::unix::fs::symlink(d.path().join(format!("{name}-target")), &leaf).unwrap(),
                1 => std::fs::create_dir(&leaf).unwrap(),
                _ => assert!(std::process::Command::new("mkfifo").arg(&leaf).status().unwrap().success()),
            }
            ensure_pool_dir_ignored(&root, name).unwrap();
            assert!(!d.path().join(format!("{name}-target")).exists(), "{name}");
            assert!(!leaf.is_file(), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_permission_errors_name_the_component_like_python() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new();
        assert_permissions_are_enforced(d.path());
        let set = |path: &Path, mode: u32| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        let root = d.path().join("home");
        std::fs::create_dir_all(root.join("work")).unwrap();
        set(&root.join("work"), 0o500);
        let folder = ensure_pool_dir_ignored(&root, "work").unwrap_err();
        set(&root.join("work"), 0o700);
        set(&root, 0o500);
        let parent = ensure_pool_dir_ignored(&root, "absent").unwrap_err();
        set(&root, 0o700);
        set(&root.join("work"), 0o000);
        let closed = ensure_pool_dir_ignored(&root, "work").unwrap_err();
        set(&root.join("work"), 0o700);
        for (error, name) in [(folder, ".gitignore"), (parent, "absent"), (closed, "work")] {
            assert_eq!(error.type_name(), "PermissionError");
            assert_eq!(error.to_string(), format!("[Errno 13] Permission denied: '{name}'"));
        }
    }

    /// 링크 폴더는 링크로 보고 무시 파일을 쓰지 않으며, 같은 이름이 실제 폴더면 쓴다(test_engine_ignore_files 옮김).
    /// 판정 함수는 unix 심볼릭 링크와 Windows 정션 모두 링크로 본다(test_delegate_channel_guard 옮김).
    #[test]
    fn link_folder_counts_as_a_link_and_real_folder_gets_the_file() {
        let d = TempDir::new();
        let root = d.path().join("home");
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        link_folder(&root.join("work"), &outside);
        assert!(metadata_is_linklike(&std::fs::symlink_metadata(root.join("work")).unwrap()));
        assert!(!metadata_is_linklike(&std::fs::symlink_metadata(&outside).unwrap()));
        ensure_pool_dir_ignored(&root, "work").unwrap();
        assert!(!outside.join(".gitignore").exists() && !root.join("work/.gitignore").exists());
        remove_link_folder(&root.join("work"));
        std::fs::create_dir(root.join("work")).unwrap();
        ensure_pool_dir_ignored(&root, "work").unwrap();
        assert_eq!(read(&root.join("work/.gitignore")), b"*\n");
    }

    #[cfg(unix)]
    fn link_folder(link: &Path, target: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[cfg(unix)]
    fn remove_link_folder(link: &Path) {
        std::fs::remove_file(link).unwrap();
    }

    #[cfg(windows)]
    fn plain(path: &Path) -> std::path::PathBuf {
        let text = display(path);
        std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    }

    #[cfg(windows)]
    fn link_folder(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(plain(link))
            .arg(plain(target))
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    #[cfg(windows)]
    fn remove_link_folder(link: &Path) {
        std::fs::remove_dir(link).unwrap();
    }

    /// Windows: 정션 폴더 직접 쓰기 거절(D4), 폴더 자리의 파일 거절(D3), 무시 파일 자리의 폴더는 `[WinError 5]`(D5), 무시 파일
    /// 자리의 링크는 있음(대상을 만들지 않음), 조상 정션 거절.
    #[cfg(windows)]
    #[test]
    fn windows_junctions_files_and_folders_in_place() {
        let d = TempDir::new();
        let root = d.path().join("home");
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        link_folder(&root.join("work"), &outside);
        assert_eq!(
            ensure_dir_ignored(&root, "work").unwrap_err().to_string(),
            "경로가 안전하지 않습니다(symlink·조상 symlink·repo 밖): work/.gitignore"
        );
        let error = create_new_nofollow(&root, Path::new("work/sub/new.md"), 0o644, true).unwrap_err();
        assert_eq!(error.type_name(), "UnsafeDestPathError");
        assert!(!outside.join(".gitignore").exists() && !outside.join("sub").exists());
        std::fs::write(root.join("file"), b"x").unwrap();
        assert_eq!(
            ensure_pool_dir_ignored(&root, "file").unwrap_err().to_string(),
            refusal_text(NOT_A_DIRECTORY_REASON, Path::new("file/.gitignore"))
        );
        std::fs::create_dir_all(root.join("dirleaf/.gitignore")).unwrap();
        let error = ensure_pool_dir_ignored(&root, "dirleaf").unwrap_err();
        assert_eq!(error.type_name(), "PermissionError");
        assert!(error.to_string().starts_with("[WinError 5] "), "{error}");
        assert!(error.to_string().ends_with(&format!(": {}", pm_pycompat::pyfmt::py_repr_str(&display(&root.join("dirleaf").join(".gitignore"))))));
        std::fs::create_dir(root.join("linkleaf")).unwrap();
        let target = d.path().join("linkleaf-target");
        // 심볼릭 링크 만들기는 개발자 모드가 필요하다(VM 은 켜져 있다). 만들지 못하면 시험이 실패한다.
        std::os::windows::fs::symlink_file(&target, root.join("linkleaf/.gitignore")).unwrap();
        ensure_pool_dir_ignored(&root, "linkleaf").unwrap();
        assert!(!target.exists(), "무시 파일 자리의 링크 너머를 만들지 않는다");
        remove_link_folder(&root.join("work"));
    }
}
