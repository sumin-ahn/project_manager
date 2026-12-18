//! 링크를 거절하는 대상 쓰기와 홈 안 폴더의 무시 파일 (Python `infra/install_files.py` 의 3단계 몫과
//! `infra/native_agent_card._metadata_is_linklike`).
//!
//! Unix 는 폴더 기술자 기준 열기(`openat` + `O_NOFOLLOW`, `unix_sys`)로 성분마다 링크를 거절한다. Windows 는 성분마다
//! `symlink_metadata` 로 이름 대리 링크(심볼릭 링크·디렉터리 정션)를 거절하고 마지막 이름은 새로 만들기로만 연다. 이 티켓은
//! 만들기 열기 하나만 옮긴다.
//!
//! 6단계 R6-02 몫: 계획 때 고정한 뿌리(`DestRoot`) 아래 읽기·쓰기(열기마다 뿌리 신원 대조, 내용 열기는 일반 파일만), 백업과
//! 순번 자리, 복사 액션 적용(첫 실패에서 멈춤), 줄 끝을 지키는 쓰기, 그린 산출 쓰기(Python `render_io`·`update_render`), 계획
//! 단계의 자리 거절(`PlanRefusal`). 링크 자체 백업과 Windows 확장 경로 표기 규칙은 옮기지 않는다(링크는 계획에서 거절, K2).

use crate::fs::FsError;
use crate::paths::display;
use crate::shipped::ShippedFile;
use crate::ticket_store::dominant_newline;
use pm_core::exit::EngineError;
use pm_core::install_rules::{BACKUP_DIR_NAME, LITE_SUFFIX};
use pm_core::markdown_text::normalized_newlines;
use std::collections::BTreeSet;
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
/// Python `DestRootSwappedError`·`PlanStateChangedError` 의 이름.
const ROOT_SWAPPED_TYPE_NAME: &str = "DestRootSwappedError";
const PLAN_STATE_TYPE_NAME: &str = "PlanStateChangedError";
/// ENOTDIR 의 거절 사유(Windows 가 폴더 자리의 파일에도 쓴다).
const NOT_A_DIRECTORY_REASON: &str = "경로 컴포넌트가 디렉토리가 아님 — 교체·구조 변경 의심";

/// 대상 쓰기의 실패 — 경로가 안전하지 않아 거절(`UnsafeDestPathError`), 고정한 뿌리가 바뀜(`DestRootSwappedError`), 계획 뒤
/// 대상 상태가 바뀜(`PlanStateChangedError`), 쓰기 전 계획 거절(R6-02), 그 밖의 OS 오류.
#[derive(Debug)]
pub enum DestError {
    Unsafe(String),
    RootSwapped(String),
    PlanStateChanged(String),
    Refused(PlanRefusal),
    Fs(FsError),
}

impl DestError {
    pub fn type_name(&self) -> &'static str {
        match self {
            DestError::Unsafe(_) => UNSAFE_TYPE_NAME,
            DestError::RootSwapped(_) => ROOT_SWAPPED_TYPE_NAME,
            DestError::PlanStateChanged(_) => PLAN_STATE_TYPE_NAME,
            DestError::Refused(refusal) => refusal.type_name(),
            DestError::Fs(error) => error.type_name(),
        }
    }

    /// 대상(또는 그 중간 폴더)이 없다는 OS 오류인가(`NotFound`·`NotADirectory` 만, 공통 규칙).
    pub fn is_absent(&self) -> bool {
        matches!(self, DestError::Fs(FsError::Io { error, .. }) if crate::fs::is_absent(error))
    }
}

impl std::fmt::Display for DestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DestError::Unsafe(message) | DestError::RootSwapped(message) | DestError::PlanStateChanged(message) => f.write_str(message),
            DestError::Refused(refusal) => f.write_str(refusal.message()),
            DestError::Fs(error) => write!(f, "{error}"),
        }
    }
}

impl From<DestError> for EngineError {
    fn from(error: DestError) -> Self {
        match error {
            DestError::Fs(error) => error.into(),
            other => EngineError::new(other.type_name(), other.to_string()),
        }
    }
}

/// 쓰기 전 계획 거절(Python `FileVsDirConflict`·`AncestorConflict`, Rust 판이 더한 출하 파일 자리의 링크·일반 파일 아님). 거절한
/// 계획은 홈에 아무것도 쓰지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanRefusal {
    FileVsDir(String),
    Ancestor(String),
    DestLink(String),
    NotRegular(String),
}

impl PlanRefusal {
    pub fn type_name(&self) -> &'static str {
        match self {
            PlanRefusal::FileVsDir(_) => "FileVsDirConflict",
            PlanRefusal::Ancestor(_) => "AncestorConflict",
            PlanRefusal::DestLink(_) | PlanRefusal::NotRegular(_) => UNSAFE_TYPE_NAME,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            PlanRefusal::FileVsDir(message) | PlanRefusal::Ancestor(message) | PlanRefusal::DestLink(message) | PlanRefusal::NotRegular(message) => {
                message
            }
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
    use std::os::fd::OwnedFd;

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

    // ── 고정한 뿌리 아래 열기 (R6-02) ──

    /// (장치, 아이노드) 를 뿌리 신원 꼴로.
    fn identity_of(dev: u64, ino: u64) -> RootIdentity {
        (dev, u128::from(ino))
    }

    /// `dest_root_identity` — 링크를 따라간 뿌리의 (장치, 아이노드).
    pub(super) fn root_identity(metadata: &std::fs::Metadata, _path: &Path) -> std::io::Result<RootIdentity> {
        use std::os::unix::fs::MetadataExt;
        Ok(identity_of(metadata.dev(), metadata.ino()))
    }

    /// `_open_dest_root_fd` — 뿌리를 열고 그 기술자로 고정 신원을 대조한다. 실패는 모두 뿌리 교체 갈래다.
    fn open_root(root: &DestRoot) -> Result<OwnedFd, DestError> {
        let fd = unix_sys::open_dir(&root.path).map_err(|error| root.open_failed(error))?;
        let entry = unix_sys::fstat_entry(&fd).map_err(|error| root.open_failed(error))?;
        if identity_of(entry.dev, entry.ino) != root.identity {
            return Err(root.swapped());
        }
        Ok(fd)
    }

    /// 뿌리에서 `parents` 를 성분마다 링크를 거절하며 연다. `create` 면 없는 폴더를 만든다.
    fn walk(root: &DestRoot, rel: &Path, parents: &[&OsStr], create: bool) -> Result<OwnedFd, DestError> {
        let mut current = open_root(root)?;
        for &name in parents {
            current = match unix_sys::open_dir_at(&current, name) {
                Ok(next) => next,
                Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                    match unix_sys::mkdir_at(&current, name, NEW_DIR_MODE) {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(DestError::Fs(FsError::io(error, Path::new(name)))),
                    }
                    unix_sys::open_dir_at(&current, name).map_err(|error| refusal(rel, name, error))?
                }
                Err(error) => return Err(refusal(rel, name, error)),
            };
        }
        Ok(current)
    }

    fn access_flags(access: Access) -> unix_sys::FileAccess {
        match access {
            Access::Read => unix_sys::FileAccess::Read,
            Access::ReadWrite => unix_sys::FileAccess::ReadWrite,
            Access::WriteTruncate => unix_sys::FileAccess::WriteTruncate,
        }
    }

    /// 있는 일반 파일을 연다(`regular_only`). 연 파일이 일반 파일이 아니면 거절이다.
    pub(super) fn open_leaf(root: &DestRoot, rel: &Path, access: Access) -> Result<File, DestError> {
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let dir = walk(root, rel, parents, false)?;
        let file = unix_sys::open_file_at(&dir, leaf, access_flags(access)).map_err(|error| refusal(rel, leaf, error))?;
        regular_or_refuse(file, rel)
    }

    /// 새 파일을 만든다. 이름이 이미 있으면 None.
    pub(super) fn create_leaf(root: &DestRoot, rel: &Path, mode: u32, create_parents: bool) -> Result<Option<File>, DestError> {
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let dir = walk(root, rel, parents, create_parents)?;
        match unix_sys::create_new_file_at(&dir, leaf, mode) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
            Err(error) => Err(refusal(rel, leaf, error)),
        }
    }

    /// 폴더 사슬을 성분마다 링크를 거절하며 만든다.
    pub(super) fn ensure_dir(root: &DestRoot, rel: &Path) -> Result<(), DestError> {
        let parts = relative_parts(rel)?;
        walk(root, rel, &parts, true).map(drop)
    }

    /// 성분마다 링크를 거절하며 연 폴더의 권한을 바꾼다(`fchmod`).
    pub(super) fn chmod_dir(root: &DestRoot, rel: &Path, mode: u32) -> Result<(), DestError> {
        use std::os::unix::fs::PermissionsExt;
        let parts = relative_parts(rel)?;
        let dir = File::from(walk(root, rel, &parts, false)?);
        dir.set_permissions(std::fs::Permissions::from_mode(mode)).map_err(|error| DestError::Fs(FsError::io(error, rel)))
    }

    fn kind_of(entry: &unix_sys::EntryStat) -> LeafKind {
        if entry.is_symlink() {
            LeafKind::Link
        } else if entry.is_dir() {
            LeafKind::Directory
        } else if entry.is_regular() {
            LeafKind::Regular
        } else {
            LeafKind::Other
        }
    }

    /// 마지막 성분을 부모 폴더 기술자 안에서 링크를 따라가지 않고 본다. 그것이나 중간 폴더가 없으면 None.
    fn leaf_entry(root: &DestRoot, rel: &Path) -> Result<Option<unix_sys::EntryStat>, DestError> {
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let dir = match walk(root, rel, parents, false) {
            Ok(dir) => dir,
            Err(error) if error.is_absent() => return Ok(None),
            Err(error) => return Err(error),
        };
        match unix_sys::stat_at_nofollow(&dir, leaf) {
            Ok(entry) => Ok(Some(entry)),
            Err(error) if crate::fs::is_absent(&error) => Ok(None),
            Err(error) => Err(DestError::Fs(FsError::io(error, Path::new(leaf)))),
        }
    }

    pub(super) fn leaf_kind(root: &DestRoot, rel: &Path) -> Result<Option<LeafKind>, DestError> {
        Ok(leaf_entry(root, rel)?.as_ref().map(kind_of))
    }

    /// 부모 폴더 기술자 안에서 일반 파일 하나를 지운다(R6-06 K2). 끝 이름은 링크를 따라가지 않고 보고, 폴더 항목 이름에 정확히 같은
    /// 이름이 있어야 한다(대소문자를 가리지 않는 파일 시스템에서 다른 이름의 파일을 지우지 않는다).
    pub(super) fn remove_leaf(root: &DestRoot, rel: &Path) -> Result<(), DestError> {
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let dir = walk(root, rel, parents, false)?;
        let entry = unix_sys::stat_at_nofollow(&dir, leaf).map_err(|error| DestError::Fs(FsError::io(error, rel)))?;
        match kind_of(&entry) {
            LeafKind::Regular => {}
            LeafKind::Link => return Err(DestError::Unsafe(refusal_text(LINK_REASON, rel))),
            LeafKind::Directory | LeafKind::Other => return Err(not_regular(rel)),
        }
        let names = unix_sys::read_dir_names(&dir).map_err(|error| DestError::Fs(FsError::io(error, rel)))?;
        if !names.iter().any(|name| name.as_os_str() == *leaf) {
            return Err(DestError::Unsafe(refusal_text(NAME_MISMATCH_REASON, rel)));
        }
        unix_sys::unlink_at(&dir, leaf, false).map_err(|error| DestError::Fs(FsError::io(error, rel)))
    }

    /// 고정한 뿌리 아래 항목 하나를 부모 폴더 기술자 안에서 지운다(T-1164). 중간 성분은 `O_NOFOLLOW` 로 열어 링크면 거절하고, 끝
    /// 이름은 링크를 따라가지 않고 본다. 폴더는 트리째(`force_rmtree_at`, 안의 링크는 링크만), 그 밖(파일·링크·FIFO 등)은 그 이름만
    /// 지운다. 끝 이름이나 중간 폴더가 없으면 거짓이다.
    pub(super) fn remove_entry(root: &DestRoot, rel: &Path) -> Result<bool, DestError> {
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let dir = match walk(root, rel, parents, false) {
            Ok(dir) => dir,
            Err(error) if error.is_absent() => return Ok(false),
            Err(error) => return Err(error),
        };
        let entry = match unix_sys::stat_at_nofollow(&dir, leaf) {
            Ok(entry) => entry,
            Err(error) if crate::fs::is_absent(&error) => return Ok(false),
            Err(error) => return Err(DestError::Fs(FsError::io(error, rel))),
        };
        let shown = root.path().join(rel);
        if entry.is_dir() {
            crate::fs::force_rmtree_at(&dir, leaf, &shown).map_err(DestError::Fs)?;
            return Ok(true);
        }
        match unix_sys::unlink_at(&dir, leaf, false) {
            Ok(()) => Ok(true),
            Err(error) if crate::fs::is_absent(&error) => Ok(false),
            Err(error) => Err(DestError::Fs(FsError::io(error, &shown))),
        }
    }

    /// 쓴 기술자와 지금 그 자리 항목이 같은 파일인가(`(장치, 아이노드, 종류)`). 다르면 계획 뒤 상태 바뀜이다.
    pub(super) fn written_file_still_in_place(root: &DestRoot, rel: &Path, file: &File) -> Result<bool, DestError> {
        use std::os::unix::fs::MetadataExt;
        const FORMAT_BITS: u32 = 0o170_000;
        let written = file.metadata().map_err(|error| DestError::Fs(FsError::io(error, rel)))?;
        Ok(leaf_entry(root, rel)?.is_some_and(|entry| {
            (entry.dev, entry.ino, entry.mode & FORMAT_BITS) == (written.dev(), written.ino(), written.mode() & FORMAT_BITS)
        }))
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

    // ── 고정한 뿌리 아래 열기 (R6-02) ──
    //
    // Windows 는 폴더 기술자 기준 열기가 없어 성분마다 열기 직전에 `symlink_metadata` 로 본다(창을 좁힐 뿐 구조적으로 닫지
    // 않는다. Python 대체 동작과 같다). 뿌리 신원은 `fs::file_identity_nofollow`(볼륨 번호·파일 번호)다.

    fn link_refusal(rel: &Path) -> DestError {
        DestError::Unsafe(format!("경로가 안전하지 않습니다(symlink·조상 symlink·repo 밖): {}", posix_text(rel)))
    }

    pub(super) fn root_identity(_metadata: &std::fs::Metadata, path: &Path) -> std::io::Result<RootIdentity> {
        crate::fs::file_identity_nofollow(path)
    }

    fn open_root(root: &DestRoot) -> Result<std::path::PathBuf, DestError> {
        match std::fs::metadata(&root.path) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(root.open_failed(std::io::Error::from(std::io::ErrorKind::NotADirectory))),
            Err(error) => return Err(root.open_failed(error)),
        }
        let identity = crate::fs::file_identity_nofollow(&root.path).map_err(|error| root.open_failed(error))?;
        if identity != root.identity {
            return Err(root.swapped());
        }
        Ok(root.path.clone())
    }

    fn walk(root: &DestRoot, rel: &Path, parents: &[&OsStr], create: bool) -> Result<std::path::PathBuf, DestError> {
        let mut current = open_root(root)?;
        for &name in parents {
            current.push(name);
            let mut created = false;
            loop {
                match std::fs::symlink_metadata(&current) {
                    Ok(metadata) if metadata.file_type().is_symlink() => return Err(link_refusal(rel)),
                    Ok(metadata) if !metadata.is_dir() => return Err(DestError::Unsafe(refusal_text(NOT_A_DIRECTORY_REASON, rel))),
                    Ok(_) => break,
                    Err(error) if create && !created && error.kind() == std::io::ErrorKind::NotFound => {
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
        Ok(current)
    }

    fn leaf_metadata(path: &Path) -> Result<Option<std::fs::Metadata>, DestError> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) => Ok(Some(metadata)),
            Err(error) if crate::fs::is_absent(&error) => Ok(None),
            Err(error) => Err(DestError::Fs(FsError::io(error, path))),
        }
    }

    /// 끝 이름은 재분석 지점을 따라가지 않고 열고(`FILE_FLAG_OPEN_REPARSE_POINT`), 링크 판정과 일반 파일 확인은 연 손잡이로 한다
    /// (설계 5.1절·14장). 손잡이 속성에 재분석 지점이 있으면(심볼릭 링크·정션·그 밖 재분석 지점) 거절한다. 자르기는 확인 뒤에 한다
    /// (열면서 자르면 확인 전에 그 자리를 바꾼다).
    pub(super) fn open_leaf(root: &DestRoot, rel: &Path, access: Access) -> Result<File, DestError> {
        use std::os::windows::fs::OpenOptionsExt;
        // winbase.h — 재분석 지점 자체를 연다(따라가지 않는다). `fs.rs` 의 같은 이름 상수와 같은 값.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let target = walk(root, rel, parents, false)?.join(leaf);
        // 폴더는 `FILE_FLAG_BACKUP_SEMANTICS` 없이 열면 접근 거부로 끝나므로 먼저 경로로 보아 일반 파일 아님으로 거절한다(판정의
        // 근거는 아래 손잡이 확인이다).
        match leaf_metadata(&target)? {
            Some(metadata) if metadata.file_type().is_symlink() => return Err(link_refusal(rel)),
            Some(metadata) if !metadata.is_file() => return Err(not_regular(rel)),
            _ => {}
        }
        let mut options = std::fs::OpenOptions::new();
        match access {
            Access::Read => options.read(true),
            Access::ReadWrite | Access::WriteTruncate => options.read(access == Access::ReadWrite).write(true),
        };
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let file = options.open(&target).map_err(|error| DestError::Fs(FsError::io(error, &target)))?;
        let metadata = file.metadata().map_err(|error| DestError::Fs(FsError::io(error, &target)))?;
        if metadata_is_linklike(&metadata) {
            return Err(link_refusal(rel));
        }
        let file = regular_or_refuse(file, rel)?;
        if access == Access::WriteTruncate {
            file.set_len(0).map_err(|error| DestError::Fs(FsError::io(error, &target)))?;
        }
        Ok(file)
    }

    pub(super) fn create_leaf(root: &DestRoot, rel: &Path, _mode: u32, create_parents: bool) -> Result<Option<File>, DestError> {
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let target = walk(root, rel, parents, create_parents)?.join(leaf);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
            Err(error) => Err(DestError::Fs(FsError::io(error, &target))),
        }
    }

    pub(super) fn ensure_dir(root: &DestRoot, rel: &Path) -> Result<(), DestError> {
        let parts = relative_parts(rel)?;
        walk(root, rel, &parts, true).map(drop)
    }

    /// Windows 에는 권한 비트가 없다(성분 확인만 한다).
    pub(super) fn chmod_dir(root: &DestRoot, rel: &Path, _mode: u32) -> Result<(), DestError> {
        let parts = relative_parts(rel)?;
        walk(root, rel, &parts, false).map(drop)
    }

    pub(super) fn leaf_kind(root: &DestRoot, rel: &Path) -> Result<Option<LeafKind>, DestError> {
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let parent = match walk(root, rel, parents, false) {
            Ok(parent) => parent,
            Err(error) if error.is_absent() => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(leaf_metadata(&parent.join(leaf))?.map(|metadata| {
            if metadata.file_type().is_symlink() {
                LeafKind::Link
            } else if metadata.is_dir() {
                LeafKind::Directory
            } else if metadata.is_file() {
                LeafKind::Regular
            } else {
                LeafKind::Other
            }
        }))
    }

    /// 성분마다 링크를 거절하며 찾은 부모 폴더에서 일반 파일 하나를 지운다(R6-06 K2). 끝 이름은 경로로 보아 링크(재분석 지점)·폴더·일반
    /// 파일 아님을 거절하고, 폴더 항목 이름에 정확히 같은 이름이 있어야 한다(대소문자만 다른 이름의 파일을 지우지 않는다). 읽기 전용
    /// 파일은 지우지 못하고 그 OS 오류다.
    pub(super) fn remove_leaf(root: &DestRoot, rel: &Path) -> Result<(), DestError> {
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let parent = walk(root, rel, parents, false)?;
        let target = parent.join(leaf);
        match leaf_metadata(&target)? {
            Some(metadata) if metadata_is_linklike(&metadata) => return Err(link_refusal(rel)),
            Some(metadata) if !metadata.is_file() => return Err(not_regular(rel)),
            Some(_) => {}
            None => return Err(DestError::Fs(FsError::io(std::io::Error::from(std::io::ErrorKind::NotFound), &target))),
        }
        let names = std::fs::read_dir(&parent).map_err(|error| DestError::Fs(FsError::io(error, &parent)))?;
        let mut exact = false;
        for entry in names {
            let entry = entry.map_err(|error| DestError::Fs(FsError::io(error, &parent)))?;
            exact |= entry.file_name().as_os_str() == *leaf;
        }
        if !exact {
            return Err(DestError::Unsafe(refusal_text(NAME_MISMATCH_REASON, rel)));
        }
        std::fs::remove_file(&target).map_err(|error| DestError::Fs(FsError::io(error, &target)))
    }

    /// 성분마다 링크를 거절하며 찾은 부모 폴더에서 항목 하나를 지운다(T-1164, 경로 걷기라 창을 좁힐 뿐이다). 끝 이름이 링크류(심볼릭
    /// 링크·정션·그 밖 재분석 지점)면 그 항목만(폴더 속성이면 `remove_dir`, 아니면 `remove_file`), 폴더면 트리째(`force_rmtree`),
    /// 파일이면 `force_unlink` 로 지운다. 끝 이름이나 중간 폴더가 없으면 거짓이다.
    pub(super) fn remove_entry(root: &DestRoot, rel: &Path) -> Result<bool, DestError> {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10; // winnt.h
        let parts = relative_parts(rel)?;
        let (leaf, parents) = parts.split_last().expect("성분은 하나 이상이다");
        let parent = match walk(root, rel, parents, false) {
            Ok(parent) => parent,
            Err(error) if error.is_absent() => return Ok(false),
            Err(error) => return Err(error),
        };
        let target = parent.join(leaf);
        let Some(metadata) = leaf_metadata(&target)? else { return Ok(false) };
        if metadata_is_linklike(&metadata) {
            let removed =
                if metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 { std::fs::remove_dir(&target) } else { std::fs::remove_file(&target) };
            return match removed {
                Ok(()) => Ok(true),
                Err(error) if crate::fs::is_absent(&error) => Ok(false),
                Err(error) => Err(DestError::Fs(FsError::io(error, &target))),
            };
        }
        if metadata.is_dir() {
            crate::fs::force_rmtree(&target).map_err(DestError::Fs)?;
        } else {
            crate::fs::force_unlink(&target, false).map_err(DestError::Fs)?;
        }
        Ok(true)
    }

    /// Windows 는 연 손잡이의 정체성과 그 자리 항목을 맞대지 않는다(경로 확인만, 창을 좁힐 뿐이다).
    pub(super) fn written_file_still_in_place(root: &DestRoot, rel: &Path, _file: &File) -> Result<bool, DestError> {
        Ok(leaf_kind(root, rel)? == Some(LeafKind::Regular))
    }
}

// ── 고정한 대상 뿌리 아래 쓰기 (R6-02, Python `infra/install_files.py` 의 6단계 몫·`infra/render_io.py`·`app/update_render.py`
// 의 홈 쓰기) ──

/// 뿌리 신원 — unix `(st_dev, st_ino)`, Windows `(볼륨 번호, 파일 번호)`.
type RootIdentity = (u64, u128);
/// 새 파일 권한(umask 적용) — 실행 출하본과 그 밖.
const NEW_EXECUTABLE_MODE: u32 = 0o777;
const NEW_FILE_MODE: u32 = 0o666;
/// 백업 순번 고르기의 상한(`_backup_open_fd_nofollow` 의 `range(100)`).
const BACKUP_ATTEMPTS: u32 = 100;
const NOT_REGULAR_TEXT: &str = "경로가 일반 파일이 아닙니다(FIFO·디바이스·교체 의심)";
const LINK_REASON: &str = "symlink 교체 의심";
/// 지우려는 이름이 폴더 항목 이름과 정확히 같지 않음(대소문자를 가리지 않는 파일 시스템, R6-06).
const NAME_MISMATCH_REASON: &str = "폴더 항목 이름이 정확히 같지 않음 — 대소문자만 다른 다른 파일 의심";
const LF: &str = "\n";
const CRLF: &str = "\r\n";

/// 있는 파일 내용 열기의 접근 방식.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Read,
    ReadWrite,
    WriteTruncate,
}

/// 링크를 따라가지 않고 본 자리의 종류.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeafKind {
    Regular,
    Directory,
    Link,
    Other,
}

fn not_regular(rel: &Path) -> DestError {
    DestError::Unsafe(format!("{NOT_REGULAR_TEXT}: {}", posix_text(rel)))
}

/// 연 파일이 일반 파일이 아니면 거절(검사 대상이 연 파일 자신이다).
fn regular_or_refuse(file: File, rel: &Path) -> Result<File, DestError> {
    let metadata = file.metadata().map_err(|error| DestError::Fs(FsError::io(error, rel)))?;
    if metadata.is_file() {
        Ok(file)
    } else {
        Err(not_regular(rel))
    }
}

fn io_error(error: std::io::Error) -> DestError {
    DestError::Fs(FsError::Io { error, path: None, path2: None })
}

/// 계획 때 고정한 대상 뿌리 — 경로와 신원. 모든 열기가 뿌리를 다시 열어 신원을 대조한다.
#[derive(Debug)]
pub struct DestRoot {
    path: std::path::PathBuf,
    identity: RootIdentity,
}

impl DestRoot {
    /// `dest_root_identity` — 뿌리(자신의 링크는 따라간다)의 신원을 고정한다.
    pub fn pin(path: &Path) -> Result<DestRoot, DestError> {
        let unresolved = |error: std::io::Error| {
            DestError::Unsafe(format!(
                "dest 루트 신원을 확정할 수 없습니다: {} ({}) — 루트 교체 검사를 끄고 진행하지 않고 적용 전에 중단합니다.",
                display(path),
                FsError::io(error, path)
            ))
        };
        let metadata = std::fs::metadata(path).map_err(unresolved)?;
        if !metadata.is_dir() {
            return Err(DestError::Unsafe(format!("dest 루트가 디렉토리가 아닙니다: {}", display(path))));
        }
        let identity = platform::root_identity(&metadata, path).map_err(unresolved)?;
        Ok(DestRoot { path: path.to_path_buf(), identity })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `assert_dest_root_unchanged` — 바깥 단계(자식 프로세스 등) 앞에서 뿌리 신원을 다시 확인한다.
    pub fn check_unchanged(&self) -> Result<(), DestError> {
        let current = DestRoot::pin(&self.path).map_err(|error| DestError::RootSwapped(error.to_string()))?;
        if current.identity != self.identity {
            return Err(DestError::RootSwapped(format!(
                "dest 루트가 실행 중에 다른 디렉토리로 바뀌었습니다: {} — 남은 단계가 교체된 트리에 쓰지 않도록 즉시 중단합니다.",
                display(&self.path)
            )));
        }
        Ok(())
    }

    fn open_failed(&self, error: std::io::Error) -> DestError {
        DestError::RootSwapped(format!(
            "계획 검증 뒤 dest 루트를 열 수 없습니다: {} ({}) — 삭제·깨진 링크·비-디렉토리로 바뀐 구성이므로 즉시 전체 중단합니다.",
            display(&self.path),
            FsError::io(error, &self.path)
        ))
    }

    fn swapped(&self) -> DestError {
        DestError::RootSwapped(format!(
            "계획 검증 뒤 dest 루트가 다른 디렉토리로 바뀌었습니다: {} — 저장소 밖 트리를 건드리지 않기 위해 즉시 중단합니다.",
            display(&self.path)
        ))
    }
}

/// 뿌리에 상대 경로 성분을 하나씩 붙인 표시 경로(Python `str(dest_root / rel)`).
pub fn shown_path(root: &Path, rel: &str) -> String {
    let mut path = root.to_path_buf();
    for part in rel.split('/').filter(|part| !part.is_empty()) {
        path.push(part);
    }
    display(&path)
}

fn read_all(mut file: File) -> Result<Vec<u8>, DestError> {
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes).map_err(io_error)?;
    Ok(bytes)
}

fn utf8(bytes: Vec<u8>) -> Result<String, DestError> {
    String::from_utf8(bytes).map_err(|error| {
        let message = crate::fs::utf8_error_message(error.as_bytes(), &error.utf8_error());
        DestError::Fs(FsError::Decode(message))
    })
}

/// LF 글을 그 줄 끝으로.
fn with_newline(lf_text: &str, newline: &str) -> String {
    if newline == LF {
        lf_text.to_string()
    } else {
        lf_text.replace(LF, newline)
    }
}

/// 링크를 거절하며 읽은 일반 파일의 바이트.
pub fn read_dest_bytes(root: &DestRoot, rel: &str) -> Result<Vec<u8>, DestError> {
    read_all(platform::open_leaf(root, Path::new(rel), Access::Read)?)
}

/// `read_dest_text` — UTF-8 로 읽어 CRLF·CR 을 LF 로(판정용 읽기).
pub fn read_dest_text(root: &DestRoot, rel: &str) -> Result<String, DestError> {
    Ok(normalized_newlines(&read_dest_text_keeping_newlines(root, rel)?))
}

/// `read_dest_text_keeping_newlines` — 줄 끝을 바꾸지 않고 읽는다.
pub fn read_dest_text_keeping_newlines(root: &DestRoot, rel: &str) -> Result<String, DestError> {
    utf8(read_dest_bytes(root, rel)?)
}

/// `write_dest_text_keeping_newlines` — 있는 파일만 제자리에서 덮어쓴다(없으면 `NotFound`, 만들지 않는다).
pub fn write_dest_text_keeping_newlines(root: &DestRoot, rel: &str, text: &str) -> Result<(), DestError> {
    let mut file = platform::open_leaf(root, Path::new(rel), Access::WriteTruncate)?;
    file.write_all(text.as_bytes()).map_err(io_error)
}

/// `read_text_preserving_newline` — (CRLF 를 LF 로 바꾼 본문, 지배 줄 끝).
pub fn read_text_preserving_newline(root: &DestRoot, rel: &str) -> Result<(String, &'static str), DestError> {
    let raw = read_dest_text_keeping_newlines(root, rel)?;
    let newline = dominant_newline(&raw, LF);
    Ok((raw.replace(CRLF, LF), newline))
}

/// `write_text_preserving_newline` — LF 본문을 `newline` 으로 바꿔 쓴다. 없으면 만든다(부모 폴더는 만들지 않는다).
pub fn write_text_preserving_newline(root: &DestRoot, rel: &str, lf_text: &str, newline: &str) -> Result<(), DestError> {
    let payload = with_newline(lf_text, if newline.is_empty() { LF } else { newline });
    if inplace_candidate(root, rel)? {
        return write_dest_text_keeping_newlines(root, rel, &payload);
    }
    let Some(mut file) = platform::create_leaf(root, Path::new(rel), NEW_FILE_MODE, false)? else {
        return Err(created_after_plan(rel));
    };
    file.write_all(payload.as_bytes()).map_err(io_error)
}

/// `_ensure_dest_dir_nofollow` — 폴더 사슬을 성분마다 링크를 거절하며 만든다. 빈 경로(뿌리)는 할 일이 없다.
pub fn ensure_dest_dir(root: &DestRoot, rel_dir: &str) -> Result<(), DestError> {
    if rel_dir.split('/').all(|part| part.is_empty() || part == ".") {
        return Ok(());
    }
    platform::ensure_dir(root, Path::new(rel_dir))
}

/// 링크를 거절하며 연 폴더의 권한을 바꾼다(R6-04 의 raw 폴더 0700, Windows 는 성분 확인만).
pub fn chmod_dest_dir(root: &DestRoot, rel_dir: &str, mode: u32) -> Result<(), DestError> {
    platform::chmod_dir(root, Path::new(rel_dir), mode)
}

/// `ensure_dir_ignored(dest_root, dirname, root_identity=…)` — 고정한 뿌리 아래 `dirname/.gitignore`(`*`)를 없을 때만 만든다.
pub fn ensure_dir_ignored_pinned(root: &DestRoot, dirname: &str) -> Result<(), DestError> {
    let rel = Path::new(dirname).join(IGNORE_FILE_NAME);
    let Some(mut file) = platform::create_leaf(root, &rel, IGNORE_FILE_MODE, true)? else {
        return Ok(());
    };
    file.write_all(DIR_IGNORE_TEXT.as_bytes()).map_err(io_error)
}

/// 원자 교체의 임시 자리 이름 끝(같은 폴더의 `<이름>.tmp`, `fs::write_atomic` 과 같은 이름).
const ATOMIC_TEMP_SUFFIX: &str = ".tmp";

/// [`write_dest_atomic`] 의 임시 자리(`<rel>.tmp`)를 쓰기 전에 본다 — 없으면 None, 일반 파일이면 그 종류, 링크·폴더·일반 파일 아님이나
/// 중간 성분 링크면 거절(`Unsafe`). 막는 조건을 첫 쓰기(백업 등) 앞에서 보려는 쪽이 먼저 부른다.
pub fn atomic_temp_place(root: &DestRoot, rel: &str) -> Result<Option<LeafKind>, DestError> {
    let temp_rel = format!("{rel}{ATOMIC_TEMP_SUFFIX}");
    match dest_leaf_kind(root, &temp_rel)? {
        Some(LeafKind::Link) => Err(DestError::Unsafe(refusal_text(LINK_REASON, Path::new(&temp_rel)))),
        Some(LeafKind::Directory | LeafKind::Other) => Err(not_regular(Path::new(&temp_rel))),
        kind => Ok(kind),
    }
}

/// `_atomic_write_dest_bytes` — 고정한 뿌리 아래 `rel` 을 원자 교체로 쓴다(R6-03). 같은 폴더의 `<이름>.tmp` 를 성분마다 링크를 거절하며
/// 일반 파일로 열고(없으면 새로 만들고, 있으면 일반 파일일 때만 자른다. Python `O_CREAT|O_TRUNC|O_NOFOLLOW` 와 같은 뜻) 쓴 뒤
/// `fs::atomic_replace` 로 바꾼다. 임시 자리나 중간 폴더가 링크·폴더·일반 파일 아님이면 아무것도 쓰지 않고 거절(`Unsafe`)이다. 쓰기나
/// 교체가 실패하면 만든 임시 파일을 지운다.
pub fn write_dest_atomic(root: &DestRoot, rel: &str, bytes: &[u8]) -> Result<(), DestError> {
    let temp_rel = format!("{rel}{ATOMIC_TEMP_SUFFIX}");
    let temp = Path::new(&temp_rel);
    let mut file = match atomic_temp_place(root, rel)? {
        None => match platform::create_leaf(root, temp, NEW_FILE_MODE, false)? {
            Some(file) => file,
            None => return Err(created_after_plan(&temp_rel)),
        },
        Some(_) => platform::open_leaf(root, temp, Access::WriteTruncate)?,
    };
    let place = |rel: &str| -> std::path::PathBuf {
        let mut path = root.path().to_path_buf();
        path.extend(rel.split('/'));
        path
    };
    let (temp_path, target) = (place(&temp_rel), place(rel));
    let written = file.write_all(bytes).map_err(|error| FsError::io(error, &temp_path));
    drop(file);
    let error = match written.and_then(|()| crate::fs::atomic_replace(&temp_path, &target)) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    Err(DestError::Fs(match std::fs::remove_file(&temp_path) {
        Ok(()) => error,
        Err(cleanup) => FsError::TempLeft { error: Box::new(error), temp: crate::paths::display(&temp_path), cleanup: Box::new(FsError::io(cleanup, &temp_path)) },
    }))
}

/// 링크를 따라가지 않고 본 자리의 종류(그것이나 중간 폴더가 없으면 None). 중간 성분의 링크는 거절이다.
pub fn dest_leaf_kind(root: &DestRoot, rel: &str) -> Result<Option<LeafKind>, DestError> {
    platform::leaf_kind(root, Path::new(rel))
}

/// `_unlink_dest_relative_nofollow` — 고정한 뿌리 아래 일반 파일 하나를 지운다(R6-06 K2, 출하에서 빠진 파일). `rel` 은 `/` 로 이은
/// 홈 안 상대 경로여야 한다(빈·`.`·`..` 성분, `\`·`:`, 절대 경로는 거절). 중간 성분과 끝 이름의 링크를 따라가지 않고, 끝이 링크·폴더·
/// 일반 파일 아님이거나 폴더 항목 이름과 정확히 같지 않으면 거절한다. 없으면 그 OS 오류(`is_absent`)다. 빈 폴더는 남긴다.
pub fn remove_dest_file(root: &DestRoot, rel: &str) -> Result<(), DestError> {
    let well_formed = !rel.contains(['\\', ':']) && rel.split('/').all(|part| !part.is_empty() && part != "." && part != "..");
    if !well_formed {
        return Err(DestError::Unsafe(format!("dest 상대경로가 안전하지 않습니다: {rel}")));
    }
    platform::remove_leaf(root, Path::new(rel))
}

/// 고정한 뿌리 아래 항목 하나를 링크를 따라가지 않고 지운다(T-1164, `pm clean-tmp`). 폴더는 트리째, 링크류는 그 항목만 지우고
/// 가리키는 곳을 따라가지 않는다. 중간 성분의 링크는 거절(`Unsafe`)이다. 지웠으면 참, 끝 항목이나 중간 폴더가 없으면 거짓이다.
pub fn remove_dest_entry(root: &DestRoot, rel: &Path) -> Result<bool, DestError> {
    platform::remove_entry(root, rel)
}

/// `_is_inplace_edit_candidate` — 일반 파일이면 참, 없으면 거짓, 링크·폴더·일반 파일 아님은 거절이다.
pub fn inplace_candidate(root: &DestRoot, rel: &str) -> Result<bool, DestError> {
    match dest_leaf_kind(root, rel)? {
        None => Ok(false),
        Some(LeafKind::Regular) => Ok(true),
        Some(LeafKind::Link) => Err(DestError::Unsafe(refusal_text(LINK_REASON, Path::new(rel)))),
        Some(LeafKind::Directory | LeafKind::Other) => Err(not_regular(Path::new(rel))),
    }
}

/// 경로 기준 있음(링크를 따라가지 않는다, `os.path.lexists`). 없음은 `NotFound`·`NotADirectory` 뿐이다.
fn lexists(path: &Path) -> Result<bool, FsError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if crate::fs::is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path)),
    }
}

/// `_free_backup_path` — `base` 가 비었으면 그대로, 아니면 `base.1`·`base.2`…(끊긴 링크도 자리를 차지한다).
pub fn free_backup_rel(root: &Path, base_rel: &str) -> Result<String, FsError> {
    let path = |rel: &str| {
        let mut path = root.to_path_buf();
        path.extend(rel.split('/').filter(|part| !part.is_empty()));
        path
    };
    if !lexists(&path(base_rel))? {
        return Ok(base_rel.to_string());
    }
    let mut number = 1u64;
    loop {
        let candidate = format!("{base_rel}.{number}");
        if !lexists(&path(&candidate))? {
            return Ok(candidate);
        }
        number += 1;
    }
}

/// `_backup_open_fd_nofollow` — 연 파일의 내용을 백업 자리(차 있으면 순번)로 흘리고 실제로 쓴 자리를 돌려준다. 권한과 수정
/// 시각은 원본 것이다.
fn backup_open_file(root: &DestRoot, source: &mut File, base_rel: &str, label: &str) -> Result<String, DestError> {
    use std::io::Seek;
    let metadata = source.metadata().map_err(io_error)?;
    let mode = source_mode(&metadata);
    for _ in 0..BACKUP_ATTEMPTS {
        let target = free_backup_rel(&root.path, base_rel).map_err(DestError::Fs)?;
        let Some(mut file) = platform::create_leaf(root, Path::new(&target), mode, true)? else {
            continue;
        };
        source.seek(std::io::SeekFrom::Start(0)).map_err(io_error)?;
        std::io::copy(source, &mut file).map_err(io_error)?;
        file.set_permissions(metadata.permissions()).map_err(io_error)?;
        let mut times = std::fs::FileTimes::new();
        if let (Ok(accessed), Ok(modified)) = (metadata.accessed(), metadata.modified()) {
            times = times.set_accessed(accessed).set_modified(modified);
        }
        file.set_times(times).map_err(io_error)?;
        return Ok(target);
    }
    Err(DestError::Fs(FsError::Io {
        error: std::io::Error::other(format!("백업 경로 순번 100회 충돌: {label}")),
        path: None,
        path2: None,
    }))
}

/// 원본 권한 비트(unix). Windows 는 권한 비트가 없다.
fn source_mode(metadata: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o7777
    }
    #[cfg(windows)]
    {
        let _unused_on_this_platform = metadata;
        NEW_FILE_MODE
    }
}

/// `_copy_dest_file_nofollow` — 홈 안 일반 파일을 홈 안 백업 자리로 복사하고 실제로 쓴 자리를 돌려준다.
pub fn copy_within(root: &DestRoot, src_rel: &str, target_base_rel: &str) -> Result<String, DestError> {
    let mut source = platform::open_leaf(root, Path::new(src_rel), Access::Read)?;
    backup_open_file(root, &mut source, target_base_rel, src_rel)
}

fn vanished_after_plan(rel: &str) -> DestError {
    DestError::PlanStateChanged(format!("계획 뒤 대상이 사라졌습니다({rel}) — 새로 만들지 않기 위해 멈춥니다."))
}

fn created_after_plan(rel: &str) -> DestError {
    DestError::PlanStateChanged(format!(
        "계획 뒤 대상 상태가 달라져 복사를 멈춥니다({rel}: 계획 때 없던 파일이 생겼습니다) — 계획에 없던 처리를 하지 않기 위해 멈춥니다."
    ))
}

/// `_backup_before_inplace_edit` — 제자리 편집 전 백업. git 안전 집합은 건너뛰고, 그 밖은 `<백업 뿌리>/<상대 경로>`(순번)에
/// 둔다. 사라졌거나 일반 파일이 아니면 오류로 멈춘다. (원본, 실제 백업 자리)들을 돌려준다.
pub fn backup_before_inplace_edit(
    root: &DestRoot,
    relpaths: &[String],
    backup_root_rel: Option<&str>,
    git_safe: &BTreeSet<String>,
) -> Result<Vec<(String, String)>, DestError> {
    let Some(backup_root) = backup_root_rel else { return Ok(Vec::new()) };
    let mut written = Vec::new();
    for rel in relpaths {
        if !inplace_candidate(root, rel)? {
            return Err(vanished_after_plan(rel));
        }
        if git_safe.contains(rel) {
            continue;
        }
        ensure_dir_ignored_pinned(root, BACKUP_DIR_NAME)?;
        let target = copy_within(root, rel, &format!("{backup_root}/{rel}"))?;
        written.push((rel.clone(), target));
    }
    Ok(written)
}

/// 복사 계획의 액션 하나 — 대상 상대 경로, 계획한 판, 출하 파일, 백업 자리, 계획 때 있던 일반 파일인가, git 안전이라 백업을
/// 건너뛰는가. 링크 자리는 계획이 거절하므로 링크 상태가 없다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyAction {
    pub rel: String,
    pub tree: &'static str,
    pub source: ShippedFile,
    pub backup_rel: Option<String>,
    pub existed: bool,
    pub git_safe_skip: bool,
}

impl CopyAction {
    /// `describe()` — 계획 줄. 백업 자리는 쓰기와 같은 순번 고르기로 보인다.
    pub fn describe(&self, root: &Path) -> Result<String, FsError> {
        let dst = shown_path(root, &self.rel);
        let source_name = self.source.key.rsplit('/').next().unwrap_or(self.source.key);
        let dest_name = self.rel.rsplit('/').next().unwrap_or(&self.rel);
        let lite = if source_name.ends_with(LITE_SUFFIX) && source_name != dest_name {
            format!("  ({source_name} → {dest_name}, lite)")
        } else {
            String::new()
        };
        if let Some(backup) = &self.backup_rel {
            let free = free_backup_rel(root, backup)?;
            let tail = format!("{}/{free}", display(root).replace('\\', "/"));
            let shown = match tail.find(BACKUP_DIR_NAME) {
                Some(index) => tail[index..].to_string(),
                None => backup.rsplit('/').next().unwrap_or(backup).to_string(),
            };
            return Ok(format!("  [backup+copy] {dst}  (→ {shown}){lite}"));
        }
        if self.git_safe_skip {
            return Ok(format!("  [copy · git-safe] {dst}{lite}"));
        }
        Ok(format!("  [copy] {dst}{lite}"))
    }

    /// 있던 일반 파일 — 한 기술자로 백업 읽기와 덮어쓰기를 한다. 실행 비트를 맞추고, 쓴 뒤 자리가 다른 파일로 바뀌었으면 멈춘다.
    fn refresh_existing(&self, root: &DestRoot) -> Result<(), DestError> {
        use std::io::Seek;
        if self.backup_rel.is_some() {
            ensure_dir_ignored_pinned(root, BACKUP_DIR_NAME)?;
        }
        let rel = Path::new(&self.rel);
        let mut file = match platform::open_leaf(root, rel, Access::ReadWrite) {
            Ok(file) => file,
            Err(error) if error.is_absent() => {
                return Err(DestError::PlanStateChanged(format!(
                    "계획 뒤 대상 상태가 달라져 복사를 멈춥니다({}: {error}) — 계획에 없던 처리를 하지 않기 위해 남은 파일을 쓰지 않고 멈춥니다.",
                    self.rel
                )));
            }
            Err(error) => return Err(error),
        };
        if let Some(backup) = &self.backup_rel {
            backup_open_file(root, &mut file, backup, &self.rel)?;
        }
        file.set_len(0).map_err(io_error)?;
        file.seek(std::io::SeekFrom::Start(0)).map_err(io_error)?;
        file.write_all(self.source.bytes).map_err(io_error)?;
        match_executable_bit(&file, self.source.executable)?;
        if !platform::written_file_still_in_place(root, rel, &file)? {
            return Err(DestError::PlanStateChanged(format!(
                "쓰기 중 대상 경로가 다른 파일로 바뀌었습니다({}) — 저장한 내용이 그 자리에 보이지 않아 남은 파일을 쓰지 않고 멈춥니다(교체된 파일은 건드리지 않았습니다).",
                self.rel
            )));
        }
        Ok(())
    }

    /// 새 파일 — 부모 폴더를 만들고 `O_EXCL` 로 만든다. 계획 뒤 생긴 파일은 덮지 않고 멈춘다.
    fn write_new(&self, root: &DestRoot) -> Result<(), DestError> {
        let changed = |error: DestError| -> DestError {
            if error.is_absent() {
                DestError::PlanStateChanged(format!(
                    "계획 뒤 대상 상태가 달라져 복사를 멈춥니다({}: {error}) — 계획에 없던 처리를 하지 않기 위해 남은 파일을 쓰지 않고 멈춥니다.",
                    self.rel
                ))
            } else {
                error
            }
        };
        let parent = self.rel.rsplit_once('/').map_or("", |(parent, _)| parent);
        ensure_dest_dir(root, parent).map_err(changed)?;
        let mode = if self.source.executable { NEW_EXECUTABLE_MODE } else { NEW_FILE_MODE };
        let Some(mut file) = platform::create_leaf(root, Path::new(&self.rel), mode, false).map_err(changed)? else {
            return Err(created_after_plan(&self.rel));
        };
        file.write_all(self.source.bytes).map_err(io_error)
    }
}

/// 덮어쓴 파일의 실행 비트만 맞춘다 — 실행 출하본이면 읽기 비트가 있는 자리에 실행 비트를 더하고, 아니면 실행 비트를 모두 뺀다.
fn match_executable_bit(file: &File, executable: bool) -> Result<(), DestError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        const READ_BITS: u32 = 0o444;
        const EXECUTE_BITS: u32 = 0o111;
        let mode = file.metadata().map_err(io_error)?.permissions().mode() & 0o7777;
        let wanted = if executable { mode | ((mode & READ_BITS) >> 2) } else { mode & !EXECUTE_BITS };
        if wanted != mode {
            file.set_permissions(std::fs::Permissions::from_mode(wanted)).map_err(io_error)?;
        }
    }
    #[cfg(windows)]
    {
        let _unused_on_this_platform = (file, executable);
    }
    Ok(())
}

/// `apply_copy_plan` — 계획 차례로 하나씩 쓰고 첫 실패에서 그 오류로 멈춘다(앞서 쓴 파일은 남는다). 쓴 경로를 돌려준다. 원본은
/// 실행 파일 안 바이트 그대로다(그리기를 거치지 않아 줄 끝·UTF-8 아닌 바이트를 바꾸지 않는다).
pub fn apply_copy_plan(root: &DestRoot, plan: &[CopyAction]) -> Result<Vec<String>, DestError> {
    let mut copied = Vec::new();
    for action in plan {
        if action.existed {
            action.refresh_existing(root)?;
        } else {
            action.write_new(root)?;
        }
        copied.push(action.rel.clone());
    }
    Ok(copied)
}

/// 경로의 성분을 차례로 링크를 따라가지 않고 본다 — 링크 성분이 있거나 무엇이 없으면 None, 끝까지 있으면 끝 자리의 종류.
fn path_walk_kind(root: &Path, rel: &str) -> Result<Option<LeafKind>, FsError> {
    let mut path = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').filter(|part| !part.is_empty()).collect();
    for (index, part) in parts.iter().enumerate() {
        path.push(part);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if crate::fs::is_absent(&error) => return Ok(None),
            Err(error) => return Err(FsError::io(error, &path)),
        };
        if metadata.file_type().is_symlink() {
            return Ok(None);
        }
        if index + 1 == parts.len() {
            return Ok(Some(if metadata.is_file() {
                LeafKind::Regular
            } else if metadata.is_dir() {
                LeafKind::Directory
            } else {
                LeafKind::Other
            }));
        }
    }
    Ok(None)
}

/// `_byte_identical_skipped` — 이 하네스 어댑터 폴더 안이고 복사 계획에 없으며 대상이 출하본과 바이트가 같은 경로. 링크 성분이
/// 있거나 없거나 일반 파일이 아닌 자리는 범위 밖이다. 일반 파일 읽기 실패는 오류다.
pub fn byte_identical_skipped(
    root: &DestRoot,
    files: &[(String, ShippedFile)],
    copied: &BTreeSet<String>,
    adapter_dirs: &[&str],
) -> Result<BTreeSet<String>, DestError> {
    let mut out = BTreeSet::new();
    for (rel, source) in files {
        let in_namespace = adapter_dirs.iter().any(|dir| {
            let dir = dir.trim_end_matches('/');
            rel == dir || rel.starts_with(&format!("{dir}/"))
        });
        if !in_namespace || copied.contains(rel) {
            continue;
        }
        if path_walk_kind(&root.path, rel).map_err(DestError::Fs)? != Some(LeafKind::Regular) {
            continue;
        }
        if read_dest_bytes(root, rel)? == source.bytes {
            out.insert(rel.clone());
        }
    }
    Ok(out)
}

/// 그린 산출 하나 — 대상 상대 경로, LF 글, 새 파일일 때의 줄 끝(원본 글의 지배 줄 끝).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderOutput {
    pub relpath: String,
    pub text: String,
    pub new_file_newline: &'static str,
}

/// `_rendered_text_matches_dest` — 대상이 그린 글과 같은가(양쪽 CRLF 를 LF 로 바꿔 비교). 없거나 UTF-8 이 아니면 다름, 그 밖의
/// 읽기 실패는 오류다.
pub fn rendered_text_matches_dest(root: &DestRoot, rel: &str, rendered: &str) -> Result<bool, DestError> {
    let bytes = match read_dest_bytes(root, rel) {
        Ok(bytes) => bytes,
        Err(error) if error.is_absent() => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(String::from_utf8(bytes).is_ok_and(|current| current.replace(CRLF, LF) == rendered.replace(CRLF, LF)))
}

/// `_check_ancestor_safe` — 뿌리 아래 조상(뿌리 제외)이 링크이거나 폴더가 아니면 거절. 확인한 조상은 `checked` 에 둔다.
pub fn check_ancestor_safe(root: &Path, rel: &str, checked: &mut BTreeSet<String>) -> Result<(), DestError> {
    let parts: Vec<&str> = rel.split('/').filter(|part| !part.is_empty()).collect();
    for depth in 1..parts.len() {
        let ancestor = parts[..depth].join("/");
        if checked.contains(&ancestor) {
            continue;
        }
        let shown = shown_path(root, &ancestor);
        let mut path = root.to_path_buf();
        path.extend(&parts[..depth]);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(DestError::Refused(PlanRefusal::Ancestor(format!(
                    "dst 조상 경로가 symlink 입니다: {shown}. 링크를 따라가면 프로젝트 밖에 쓸 수 있어 거부합니다(비파괴). 해당 링크를 직접 옮기거나 제거한 뒤 다시 시도하세요."
                ))));
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(DestError::Refused(PlanRefusal::Ancestor(format!(
                    "dst 조상 경로에 디렉토리가 아닌 파일이 있습니다: {shown}. 그 안에 디렉토리를 만들 수 없어 거부합니다(부분 복사 방지). 해당 파일을 직접 옮기거나 제거한 뒤 다시 시도하세요(비파괴 — 자동 삭제하지 않습니다)."
                ))));
            }
            Ok(_) => {}
            Err(error) if crate::fs::is_absent(&error) => {}
            Err(error) => return Err(DestError::Fs(FsError::io(error, &path))),
        }
        checked.insert(ancestor);
    }
    Ok(())
}

/// 출하 파일 자리의 종류(경로 기준, 링크를 따라가지 않는다). 없으면 None.
pub fn place_kind(root: &Path, rel: &str) -> Result<Option<LeafKind>, DestError> {
    let mut path = root.to_path_buf();
    path.extend(rel.split('/').filter(|part| !part.is_empty()));
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Ok(Some(LeafKind::Link)),
        Ok(metadata) if metadata.is_dir() => Ok(Some(LeafKind::Directory)),
        Ok(metadata) if metadata.is_file() => Ok(Some(LeafKind::Regular)),
        Ok(_) => Ok(Some(LeafKind::Other)),
        Err(error) if crate::fs::is_absent(&error) => Ok(None),
        Err(error) => Err(DestError::Fs(FsError::io(error, &path))),
    }
}

/// 출하 파일 자리가 링크·폴더·일반 파일 아님이면 거절(쓰기 전 계획 단계).
pub fn refuse_unwritable_place(root: &Path, rel: &str, kind: Option<LeafKind>) -> Result<(), DestError> {
    let dst = shown_path(root, rel);
    let refusal = match kind {
        Some(LeafKind::Link) => PlanRefusal::DestLink(format!(
            "dst 위치가 symlink 입니다: {dst}. 링크를 따라가면 프로젝트 밖에 쓸 수 있어 거부합니다(비파괴). 해당 링크를 직접 옮기거나 제거한 뒤 다시 시도하세요."
        )),
        Some(LeafKind::Directory) => PlanRefusal::FileVsDir(format!(
            "dst 위치에 기존 디렉토리가 있어 파일을 쓸 수 없습니다: {dst}. 충돌하는 디렉토리를 직접 옮기거나 제거한 뒤 다시 시도하세요 (비파괴 — 사용자 디렉토리를 자동 삭제하지 않습니다)."
        )),
        Some(LeafKind::Other) => PlanRefusal::NotRegular(format!(
            "dst 위치가 일반 파일이 아닙니다(FIFO·장치 등): {dst}. 백업하고 덮을 수 없어 거부합니다(비파괴). 해당 항목을 직접 옮기거나 제거한 뒤 다시 시도하세요."
        )),
        Some(LeafKind::Regular) | None => return Ok(()),
    };
    Err(DestError::Refused(refusal))
}

/// 그린 산출을 쓰기 전 자리 확인 — 조상 링크·파일, 끝 자리의 링크·폴더·일반 파일 아님을 거절한다. 쓰지 않는다.
pub fn preflight_render_outputs(root: &DestRoot, relpaths: &[&str]) -> Result<(), DestError> {
    let mut checked = BTreeSet::new();
    for rel in relpaths {
        check_ancestor_safe(&root.path, rel, &mut checked)?;
        refuse_unwritable_place(&root.path, rel, place_kind(&root.path, rel)?)?;
    }
    Ok(())
}

/// `_write_render_outputs` — 있던 파일은 그 파일의 지배 줄 끝(UTF-8 아니면 LF)으로 한 기술자에서 읽고 자르고 쓰고, 새 파일은
/// `new_file_newline` 으로 만든다(부모 폴더를 만든다).
pub fn write_render_outputs(root: &DestRoot, outputs: &[RenderOutput]) -> Result<(), DestError> {
    use std::io::Seek;
    for output in outputs {
        let rel = output.relpath.as_str();
        if inplace_candidate(root, rel)? {
            let mut file = platform::open_leaf(root, Path::new(rel), Access::ReadWrite)?;
            let mut current = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut current).map_err(io_error)?;
            let newline = std::str::from_utf8(&current).map_or(LF, |text| dominant_newline(text, LF));
            file.set_len(0).map_err(io_error)?;
            file.seek(std::io::SeekFrom::Start(0)).map_err(io_error)?;
            file.write_all(with_newline(&output.text, newline).as_bytes()).map_err(io_error)?;
            continue;
        }
        ensure_dest_dir(root, rel.rsplit_once('/').map_or("", |(parent, _)| parent))?;
        let Some(mut file) = platform::create_leaf(root, Path::new(rel), NEW_FILE_MODE, false)? else {
            return Err(created_after_plan(rel));
        };
        file.write_all(with_newline(&output.text, output.new_file_newline).as_bytes()).map_err(io_error)?;
    }
    Ok(())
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
        let made = std::process::Command::new(crate::windows_system::system_dir().unwrap().join("cmd.exe"))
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
    // ── 고정한 뿌리 아래 쓰기 (R6-02) ──

    fn shipped(key: &'static str, bytes: &'static [u8], executable: bool) -> ShippedFile {
        ShippedFile { key, bytes, sha256: "", executable }
    }

    fn action(rel: &str, source: ShippedFile, existed: bool, backup_rel: Option<&str>) -> CopyAction {
        CopyAction {
            rel: rel.to_string(),
            tree: "claude_code",
            source,
            backup_rel: backup_rel.map(str::to_string),
            existed,
            git_safe_skip: false,
        }
    }

    /// 뿌리 아래 파일 트리(경로 → 바이트, 링크는 대상 글).
    #[cfg(unix)]
    fn tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, folder: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
            let mut entries: Vec<_> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).collect();
            entries.sort();
            for path in entries {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                let metadata = std::fs::symlink_metadata(&path).unwrap();
                if metadata.file_type().is_symlink() {
                    out.insert(rel, std::fs::read_link(&path).unwrap().to_string_lossy().as_bytes().to_vec());
                } else if metadata.is_dir() {
                    out.insert(format!("{rel}/"), Vec::new());
                    walk(root, &path, out);
                } else if metadata.is_file() {
                    out.insert(rel, std::fs::read(&path).unwrap());
                } else {
                    out.insert(rel, b"<special>".to_vec());
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    fn home_and_outside(d: &TempDir) -> (std::path::PathBuf, std::path::PathBuf) {
        let home = d.path().join("home");
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        (home, outside)
    }

    #[cfg(unix)]
    fn mkfifo(path: &Path) {
        assert!(std::process::Command::new("mkfifo").arg(path).status().unwrap().success());
    }

    /// 끊긴 링크도 백업 자리를 차지한다(`bk.md`·끊긴 `bk.md.1` → `bk.md.2`, Python
    /// `test_free_backup_path_treats_broken_symlink_as_occupied`).
    #[cfg(unix)]
    #[test]
    fn free_backup_rel_counts_broken_links_as_taken() {
        let d = TempDir::new();
        let (home, _) = home_and_outside(&d);
        assert_eq!(free_backup_rel(&home, "bk.md").unwrap(), "bk.md");
        std::fs::write(home.join("bk.md"), "a").unwrap();
        std::os::unix::fs::symlink(d.path().join("nowhere"), home.join("bk.md.1")).unwrap();
        assert_eq!(free_backup_rel(&home, "bk.md").unwrap(), "bk.md.2");
    }

    /// 제자리 편집 백업은 끊긴 링크 자리를 따라 밖에 파일을 만들지 않고 다음 순번에 쓴다(Python
    /// `test_inplace_backup_does_not_write_through_broken_symlink`). 사라진 대상은 멈춘다(Python `test_rerender_backup_reports_absent_target`).
    #[cfg(unix)]
    #[test]
    fn inplace_backup_skips_a_broken_link_slot_and_stops_on_a_vanished_target() {
        let d = TempDir::new();
        let (home, outside) = home_and_outside(&d);
        std::fs::write(home.join("doc.md"), "원본\r\n").unwrap();
        std::fs::create_dir_all(home.join(".pm_import_backups/day")).unwrap();
        std::os::unix::fs::symlink(outside.join("leak.md"), home.join(".pm_import_backups/day/doc.md")).unwrap();
        let root = DestRoot::pin(&home).unwrap();
        let written = backup_before_inplace_edit(&root, &["doc.md".to_string()], Some(".pm_import_backups/day"), &BTreeSet::new()).unwrap();
        assert_eq!(written, [("doc.md".to_string(), ".pm_import_backups/day/doc.md.1".to_string())]);
        assert_eq!(read(&home.join(".pm_import_backups/day/doc.md.1")), "원본\r\n".as_bytes());
        assert!(!outside.join("leak.md").exists());
        assert_eq!(read(&home.join(".pm_import_backups/.gitignore")), b"*\n");
        let safe: BTreeSet<String> = ["doc.md".to_string()].into();
        assert!(backup_before_inplace_edit(&root, &["doc.md".to_string()], Some(".pm_import_backups/day"), &safe).unwrap().is_empty());
        assert!(backup_before_inplace_edit(&root, &["doc.md".to_string()], None, &BTreeSet::new()).unwrap().is_empty());
        let error = backup_before_inplace_edit(&root, &["gone.md".to_string()], Some(".pm_import_backups/day"), &BTreeSet::new()).unwrap_err();
        assert_eq!(error.type_name(), "PlanStateChangedError");
        assert!(!home.join("gone.md").exists());
    }

    /// 줄 끝을 지키는 왕복과 만들지 않는 쓰기(Python `test_safe_dest_roundtrip_preserves_newlines_and_never_creates`,
    /// `test_newline_preserving_round_trip_keeps_bytes`).
    #[test]
    fn pinned_roundtrip_keeps_newlines_and_never_creates() {
        let d = TempDir::new();
        let (home, _) = home_and_outside(&d);
        std::fs::create_dir_all(home.join("w")).unwrap();
        std::fs::write(home.join("w/a.md"), b"one\r\ntwo\r\n").unwrap();
        let root = DestRoot::pin(&home).unwrap();
        assert_eq!(read_dest_text_keeping_newlines(&root, "w/a.md").unwrap(), "one\r\ntwo\r\n");
        assert_eq!(read_dest_text(&root, "w/a.md").unwrap(), "one\ntwo\n");
        let (lf, newline) = read_text_preserving_newline(&root, "w/a.md").unwrap();
        assert_eq!((lf.as_str(), newline), ("one\ntwo\n", "\r\n"));
        write_text_preserving_newline(&root, "w/a.md", &lf.replace("two", "2"), newline).unwrap();
        assert_eq!(read(&home.join("w/a.md")), b"one\r\n2\r\n");
        write_dest_text_keeping_newlines(&root, "w/a.md", "x\r\n").unwrap();
        assert_eq!(read(&home.join("w/a.md")), b"x\r\n");
        let absent = write_dest_text_keeping_newlines(&root, "w/new.md", "x").unwrap_err();
        assert!(absent.is_absent(), "{absent}");
        assert!(!home.join("w/new.md").exists());
        write_text_preserving_newline(&root, "w/new.md", "a\nb\n", "").unwrap();
        assert_eq!(read(&home.join("w/new.md")), b"a\nb\n");
        std::fs::write(home.join("w/bin"), [0xff, 0xfe]).unwrap();
        let decode = read_dest_text(&root, "w/bin").unwrap_err();
        assert_eq!(decode.to_string(), "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte");
        for (text, expected) in [("", "\n"), ("a", "\n"), ("a\r\n", "\r\n"), ("a\nb\r\n", "\n"), ("a\r\nb\n", "\r\n"), ("\n\r\n", "\n")] {
            assert_eq!(dominant_newline(text, "\n"), expected, "{text:?}");
        }
    }

    /// 내용 열기는 FIFO 에서 멈추지 않고 거절한다 — 읽기(Python `test_content_read_refuses_a_fifo_instead_of_blocking`)와 쓰기(Python
    /// `test_content_write_refuses_a_fifo`), 제자리 편집 후보·백업(Python `test_backup_refuses_a_fifo_swapped_after_precheck`).
    #[cfg(unix)]
    #[test]
    fn content_opens_refuse_a_fifo_without_blocking() {
        let d = TempDir::new();
        let (home, _) = home_and_outside(&d);
        mkfifo(&home.join("pipe"));
        let root = DestRoot::pin(&home).unwrap();
        for error in [
            read_dest_bytes(&root, "pipe").unwrap_err(),
            write_dest_text_keeping_newlines(&root, "pipe", "x").unwrap_err(),
            inplace_candidate(&root, "pipe").unwrap_err(),
            copy_within(&root, "pipe", "bk/pipe").unwrap_err(),
        ] {
            assert_eq!(error.type_name(), "UnsafeDestPathError", "{error}");
        }
        assert!(!home.join("bk").exists());
    }

    /// 계획 뒤 뿌리가 바뀐 모든 꼴(지움, 같은 이름 새 폴더, 파일, 밖 폴더 링크)은 뿌리 교체 갈래이고 밖에 쓰지 않는다. 그대로인
    /// 뿌리는 막지 않는다(Python `test_root_replacement_shapes_are_all_root_swap_class`, `test_dest_root_swap_after_plan_is_refused`,
    /// `test_root_check_error_class_is_the_same_on_both_open_strategies`, `test_root_check_does_not_block_a_healthy_root`).
    #[cfg(unix)]
    #[test]
    fn root_swap_shapes_are_all_root_swapped() {
        let d = TempDir::new();
        let (home, outside) = home_and_outside(&d);
        let root = DestRoot::pin(&home).unwrap();
        root.check_unchanged().unwrap();
        ensure_dest_dir(&root, "a/b").unwrap();
        assert!(home.join("a/b").is_dir());
        let moved = d.path().join("moved");
        for shape in ["new-folder", "file", "link", "gone"] {
            std::fs::rename(&home, &moved).unwrap();
            match shape {
                "new-folder" => std::fs::create_dir(&home).unwrap(),
                "file" => std::fs::write(&home, "x").unwrap(),
                "link" => std::os::unix::fs::symlink(&outside, &home).unwrap(),
                _ => {}
            }
            let write = ensure_dir_ignored_pinned(&root, "bk").unwrap_err();
            assert_eq!(write.type_name(), "DestRootSwappedError", "{shape}: {write}");
            assert_eq!(root.check_unchanged().unwrap_err().type_name(), "DestRootSwappedError", "{shape}");
            assert!(!outside.join("bk").exists(), "{shape}");
            match shape {
                "new-folder" => std::fs::remove_dir(&home).unwrap(),
                "file" | "link" => std::fs::remove_file(&home).unwrap(),
                _ => {}
            }
            std::fs::rename(&moved, &home).unwrap();
        }
        root.check_unchanged().unwrap();
        let file_root = DestRoot::pin(&home.join("a/b/x")).unwrap_err();
        assert!(file_root.to_string().starts_with("dest 루트 신원을 확정할 수 없습니다: "), "{file_root}");
        std::fs::write(home.join("plain"), "x").unwrap();
        assert_eq!(DestRoot::pin(&home.join("plain")).unwrap_err().to_string(), format!("dest 루트가 디렉토리가 아닙니다: {}", display(&home.join("plain"))));
    }

    /// 링크 자리·조상 링크는 따라가지 않고 거절하며, 진짜 폴더 아래 없는 대상은 후보가 아니다(Python
    /// `test_dest_file_write_refuses_symlinked_target`, `test_absent_target_under_symlinked_ancestor_is_not_silently_skipped`,
    /// `test_backup_refuses_source_swapped_after_plan`, `test_backup_refuses_when_backup_dir_is_swapped_to_outside_link`).
    #[cfg(unix)]
    #[test]
    fn links_on_the_way_are_refused_and_outside_is_untouched() {
        let d = TempDir::new();
        let (home, outside) = home_and_outside(&d);
        std::fs::write(outside.join("doc.md"), OUTSIDE_TEXT).unwrap();
        std::os::unix::fs::symlink(outside.join("doc.md"), home.join("leaf.md")).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("wiki")).unwrap();
        std::fs::create_dir(home.join("real")).unwrap();
        let root = DestRoot::pin(&home).unwrap();
        for error in [
            write_dest_text_keeping_newlines(&root, "leaf.md", "x").unwrap_err(),
            read_dest_bytes(&root, "wiki/doc.md").unwrap_err(),
            inplace_candidate(&root, "leaf.md").unwrap_err(),
            inplace_candidate(&root, "wiki/absent.md").unwrap_err(),
            copy_within(&root, "leaf.md", "bk/leaf.md").unwrap_err(),
            ensure_dest_dir(&root, "wiki/sub").unwrap_err(),
            write_render_outputs(&root, &[RenderOutput { relpath: "wiki/new.md".into(), text: "x\n".into(), new_file_newline: "\n" }]).unwrap_err(),
        ] {
            assert_eq!(error.type_name(), "UnsafeDestPathError", "{error}");
        }
        assert!(!inplace_candidate(&root, "real/absent.md").unwrap());
        assert!(!inplace_candidate(&root, "absent/absent.md").unwrap());
        std::fs::write(home.join("real/doc.md"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, home.join(".pm_import_backups")).unwrap();
        let backup = backup_before_inplace_edit(&root, &["real/doc.md".to_string()], Some(".pm_import_backups/day"), &BTreeSet::new()).unwrap_err();
        assert_eq!(backup.type_name(), "UnsafeDestPathError", "{backup}");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(outside.join("doc.md")).unwrap(), OUTSIDE_TEXT);
    }

    /// 계획에 없던 처리를 하지 않는다 — 새 파일 자리에 계획 뒤 생긴 파일은 덮지 않고, 있던 파일 자리에서 사라진 파일은 만들지 않고
    /// 멈춘다(Python `test_file_created_after_plan_is_not_overwritten_without_backup`, `test_file_deleted_after_plan_is_not_recreated`).
    #[test]
    fn apply_stops_on_files_created_or_deleted_after_plan() {
        let d = TempDir::new();
        let (home, _) = home_and_outside(&d);
        let root = DestRoot::pin(&home).unwrap();
        let source = shipped("templates/claude_code/a.md", b"shipped\n", false);
        std::fs::write(home.join("a.md"), "user\n").unwrap();
        let created = apply_copy_plan(&root, &[action("a.md", source, false, None)]).unwrap_err();
        assert_eq!(created.type_name(), "PlanStateChangedError");
        assert_eq!(read(&home.join("a.md")), b"user\n");
        let deleted = apply_copy_plan(&root, &[action("b/b.md", source, true, Some(".pm_import_backups/day/b/b.md"))]).unwrap_err();
        assert_eq!(deleted.type_name(), "PlanStateChangedError", "{deleted}");
        // 글은 실제 거동(남은 액션을 쓰지 않고 멈춤)을 적는다(리뷰 F-002).
        assert!(deleted.to_string().ends_with("멈춥니다."), "{deleted}");
        assert!(created.to_string().ends_with("멈춥니다."), "{created}");
        assert!(!home.join("b/b.md").exists());
        // 첫 실패에서 멈춘다 — 뒤 액션은 쓰지 않는다.
        let stopped = apply_copy_plan(&root, &[action("a.md", source, false, None), action("c.md", source, false, None)]);
        assert!(stopped.is_err() && !home.join("c.md").exists());
    }

    /// 복사 갈래는 바이트 그대로다 — CRLF·UTF-8 아닌 출하 바이트와 백업이 바뀌지 않는다(R6-01 리뷰가 넘긴 그리기 함수의 복사 갈래
    /// 재현: 그리기를 거치면 CRLF 가 LF 로, UTF-8 아닌 파일은 오류였다).
    #[test]
    fn copy_branch_keeps_crlf_and_non_utf8_bytes() {
        let d = TempDir::new();
        let (home, _) = home_and_outside(&d);
        let root = DestRoot::pin(&home).unwrap();
        let crlf = shipped("templates/claude_code/x.cmd", b"@echo off\r\nexit /b 0\r\n", false);
        let binary = shipped("templates/claude_code/x.bin", &[0xff, 0x00, 0x0d, 0x0a, 0xfe], false);
        std::fs::write(home.join("old.cmd"), b"user\r\n\xff\r\n").unwrap();
        let plan = [
            action("new.cmd", crlf, false, None),
            action("new.bin", binary, false, None),
            action("old.cmd", crlf, true, Some(".pm_import_backups/day/old.cmd")),
        ];
        assert_eq!(apply_copy_plan(&root, &plan).unwrap(), ["new.cmd", "new.bin", "old.cmd"]);
        assert_eq!(read(&home.join("new.cmd")), crlf.bytes);
        assert_eq!(read(&home.join("new.bin")), binary.bytes);
        assert_eq!(read(&home.join("old.cmd")), crlf.bytes);
        assert_eq!(read(&home.join(".pm_import_backups/day/old.cmd")), b"user\r\n\xff\r\n");
    }

    /// 덮을 때 백업을 먼저 하고 백업 폴더에 무시 파일을 둔다. 무시 파일 없는 기존 백업 폴더도 다음 백업에서 덮인다(Python
    /// `test_existing_backup_dir_without_ignore_file_is_covered_on_next_backup`). 실행 비트는 출하본을 따른다(unix).
    #[test]
    fn apply_backs_up_first_and_covers_the_backup_folder() {
        let d = TempDir::new();
        let (home, _) = home_and_outside(&d);
        std::fs::create_dir_all(home.join(".pm_import_backups/old")).unwrap();
        std::fs::write(home.join(".pm_import_backups/old/x"), "x").unwrap();
        std::fs::write(home.join("hook.sh"), "old hook\n").unwrap();
        let root = DestRoot::pin(&home).unwrap();
        let hook = shipped("templates/claude_code/.claude/hook.sh", b"#!/bin/sh\n", true);
        apply_copy_plan(&root, &[action("hook.sh", hook, true, Some(".pm_import_backups/day/hook.sh")), action(".claude/new.sh", hook, false, None)]).unwrap();
        assert_eq!(read(&home.join(".pm_import_backups/day/hook.sh")), b"old hook\n");
        assert_eq!(read(&home.join(".pm_import_backups/.gitignore")), b"*\n");
        assert_eq!(read(&home.join("hook.sh")), b"#!/bin/sh\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |rel: &str| std::fs::metadata(home.join(rel)).unwrap().permissions().mode() & 0o111;
            assert_ne!(mode("hook.sh"), 0, "덮은 실행 출하본에 실행 비트");
            assert_ne!(mode(".claude/new.sh"), 0, "새 실행 출하본에 실행 비트");
            let plain = shipped("templates/claude_code/hook.sh", b"plain\n", false);
            apply_copy_plan(&root, &[action("hook.sh", plain, true, None)]).unwrap();
            assert_eq!(mode("hook.sh"), 0, "실행이 아닌 출하본은 실행 비트를 뺀다");
        }
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(dir).args(args);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command.env("GIT_CONFIG_NOSYSTEM", "1").env("HOME", dir.join(".no-global")).env_remove("XDG_CONFIG_HOME");
        let output = command.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    /// 복사 액션과 제자리 편집 백업 모두 git 상태에 백업 폴더를 남기지 않는다(Python `test_every_backup_writer_leaves_git_status_clean`
    /// 의 copy-action·inplace-edit 갈래).
    #[test]
    fn every_backup_writer_leaves_git_status_clean() {
        let d = TempDir::new();
        let (home, _) = home_and_outside(&d);
        git_in(&home, &["init", "-q"]);
        std::fs::write(home.join("a.md"), "a\n").unwrap();
        std::fs::write(home.join("b.md"), "b\n").unwrap();
        let root = DestRoot::pin(&home).unwrap();
        let before = git_in(&home, &["status", "--porcelain", "--untracked-files=all"]);
        apply_copy_plan(&root, &[action("a.md", shipped("templates/claude_code/a.md", b"a\n", false), true, Some(".pm_import_backups/day/a.md"))]).unwrap();
        backup_before_inplace_edit(&root, &["b.md".to_string()], Some(".pm_import_backups/day"), &BTreeSet::new()).unwrap();
        assert!(home.join(".pm_import_backups/day/a.md").is_file() && home.join(".pm_import_backups/day/b.md").is_file());
        assert_eq!(git_in(&home, &["status", "--porcelain", "--untracked-files=all"]), before);
    }

    /// 그린 산출의 같음은 줄 끝을 무시하고, 다시 쓴 파일은 그 줄 끝을 지킨다. 없거나 UTF-8 아니면 다름, 그 밖의 읽기 실패는 오류다
    /// (Python `test_crlf_dest_with_same_content_is_unchanged`, `test_crlf_dest_with_different_content_is_still_update`,
    /// `test_lf_dest_case_is_unchanged_by_normalization`, `test_unreadable_or_binary_dest_is_conservative_difference`).
    #[test]
    fn render_outputs_compare_ignoring_newlines_and_keep_them() {
        let d = TempDir::new();
        let (home, _) = home_and_outside(&d);
        std::fs::write(home.join("crlf.md"), b"a\r\nb\r\n").unwrap();
        std::fs::write(home.join("lf.md"), b"a\nb\n").unwrap();
        std::fs::write(home.join("bin.md"), [0xff]).unwrap();
        let root = DestRoot::pin(&home).unwrap();
        assert!(rendered_text_matches_dest(&root, "crlf.md", "a\nb\n").unwrap());
        assert!(rendered_text_matches_dest(&root, "lf.md", "a\nb\n").unwrap());
        for (rel, rendered) in [("crlf.md", "a\nc\n"), ("crlf.md", "a\nb"), ("lf.md", "a\nb \n"), ("bin.md", "x"), ("absent.md", "x"), ("no/dir.md", "x")] {
            assert!(!rendered_text_matches_dest(&root, rel, rendered).unwrap(), "{rel} {rendered:?}");
        }
        let outputs = [
            RenderOutput { relpath: "crlf.md".into(), text: "a\nc\n".into(), new_file_newline: "\n" },
            RenderOutput { relpath: "bin.md".into(), text: "x\ny\n".into(), new_file_newline: "\r\n" },
            RenderOutput { relpath: "agents/new.md".into(), text: "n\nm\n".into(), new_file_newline: "\r\n" },
        ];
        write_render_outputs(&root, &outputs).unwrap();
        assert_eq!(read(&home.join("crlf.md")), b"a\r\nc\r\n");
        assert_eq!(read(&home.join("bin.md")), b"x\ny\n");
        assert_eq!(read(&home.join("agents/new.md")), b"n\r\nm\r\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_permissions_are_enforced(d.path());
            std::fs::set_permissions(home.join("lf.md"), std::fs::Permissions::from_mode(0o000)).unwrap();
            let error = rendered_text_matches_dest(&root, "lf.md", "a\nb\n").unwrap_err();
            std::fs::set_permissions(home.join("lf.md"), std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(error.type_name(), "PermissionError");
        }
    }

    /// 쓰기 전 자리 확인은 조상 링크·조상 파일, 끝 자리의 링크·폴더·FIFO 를 거절하고 아무것도 쓰지 않는다.
    #[cfg(unix)]
    #[test]
    fn preflight_refuses_places_and_writes_nothing() {
        let d = TempDir::new();
        let (home, outside) = home_and_outside(&d);
        std::fs::create_dir_all(home.join("a/dir.md")).unwrap();
        std::os::unix::fs::symlink(outside.join("x"), home.join("a/link.md")).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("linked")).unwrap();
        std::fs::write(home.join("file"), "x").unwrap();
        mkfifo(&home.join("a/pipe.md"));
        let root = DestRoot::pin(&home).unwrap();
        let before = tree(&home);
        for (rel, kind) in [
            ("a/dir.md", "FileVsDirConflict"),
            ("a/link.md", "UnsafeDestPathError"),
            ("a/pipe.md", "UnsafeDestPathError"),
            ("linked/x.md", "AncestorConflict"),
            ("file/x.md", "AncestorConflict"),
        ] {
            let error = preflight_render_outputs(&root, &["ok.md", rel]).unwrap_err();
            assert_eq!(error.type_name(), kind, "{rel}: {error}");
        }
        preflight_render_outputs(&root, &["ok.md", "a/new.md", "deep/new.md"]).unwrap();
        assert_eq!(tree(&home), before);
        assert!(!outside.join("x").exists());
    }

    /// 바이트 같은 건너뜀은 어댑터 폴더 안·복사 계획 밖·일반 파일·같은 바이트만이다(링크 성분은 범위 밖).
    #[cfg(unix)]
    #[test]
    fn byte_identical_skipped_takes_only_identical_regular_files() {
        let d = TempDir::new();
        let (home, outside) = home_and_outside(&d);
        std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
        std::fs::write(home.join(".claude/same.md"), "s").unwrap();
        std::fs::write(home.join(".claude/diff.md"), "d").unwrap();
        std::fs::write(home.join(".claude/copied.md"), "c").unwrap();
        std::fs::write(home.join("outside-ns.md"), "o").unwrap();
        std::fs::write(outside.join("s.md"), "s").unwrap();
        std::os::unix::fs::symlink(outside.join("s.md"), home.join(".claude/link.md")).unwrap();
        let files: Vec<(String, ShippedFile)> = [
            (".claude/same.md", &b"s"[..]),
            (".claude/diff.md", &b"x"[..]),
            (".claude/copied.md", &b"c"[..]),
            (".claude/link.md", &b"s"[..]),
            (".claude/absent.md", &b"a"[..]),
            ("outside-ns.md", &b"o"[..]),
        ]
        .into_iter()
        .map(|(rel, bytes)| (rel.to_string(), shipped("templates/claude_code/k", bytes, false)))
        .collect();
        let copied: BTreeSet<String> = [".claude/copied.md".to_string()].into();
        let root = DestRoot::pin(&home).unwrap();
        let skipped = byte_identical_skipped(&root, &files, &copied, &[".claude/"]).unwrap();
        assert_eq!(skipped, [".claude/same.md".to_string()].into());
    }

    /// 링크를 따라가지 않고 연 폴더의 권한을 바꾼다(R6-04 의 raw 폴더 0700).
    #[cfg(unix)]
    #[test]
    fn chmod_dest_dir_does_not_follow_links() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new();
        let (home, outside) = home_and_outside(&d);
        std::fs::create_dir_all(home.join("a/raw")).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("a/out")).unwrap();
        let root = DestRoot::pin(&home).unwrap();
        chmod_dest_dir(&root, "a/raw", 0o700).unwrap();
        assert_eq!(std::fs::metadata(home.join("a/raw")).unwrap().permissions().mode() & 0o777, 0o700);
        let before = std::fs::metadata(&outside).unwrap().permissions().mode();
        assert_eq!(chmod_dest_dir(&root, "a/out", 0o700).unwrap_err().type_name(), "UnsafeDestPathError");
        assert_eq!(std::fs::metadata(&outside).unwrap().permissions().mode(), before);
    }

    /// Windows: 정션 조상·정션 백업 폴더 거절, 없는 폴더 사슬·백업 부모 만들기, 뿌리를 정션으로 바꾸면 뿌리 교체(Python
    /// `test_recheck_fallback_*` 일곱의 Windows 갈래, VM 에서 돈다).
    #[cfg(windows)]
    #[test]
    fn windows_pinned_writes_refuse_junctions_and_create_chains() {
        let d = TempDir::new();
        let home = plain(&d.path().join("home"));
        let outside = plain(&d.path().join("outside"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let root = DestRoot::pin(&home).unwrap();
        ensure_dest_dir(&root, "a/b/c").unwrap();
        assert!(home.join("a").join("b").join("c").is_dir());
        std::fs::write(home.join("doc.md"), "x").unwrap();
        let written = backup_before_inplace_edit(&root, &["doc.md".to_string()], Some(".pm_import_backups/day"), &BTreeSet::new()).unwrap();
        assert_eq!(written[0].1, ".pm_import_backups/day/doc.md");
        link_folder(&home.join("wiki"), &outside);
        assert_eq!(ensure_dest_dir(&root, "wiki/sub").unwrap_err().type_name(), "UnsafeDestPathError");
        assert_eq!(read_dest_bytes(&root, "wiki/x.md").unwrap_err().type_name(), "UnsafeDestPathError");
        let backup = copy_within(&root, "doc.md", "wiki/bk/doc.md").unwrap_err();
        assert_eq!(backup.type_name(), "UnsafeDestPathError");
        assert!(!outside.join("sub").exists() && !outside.join("bk").exists());
        remove_link_folder(&home.join("wiki"));
        // 끝 이름이 홈 밖 파일 심볼릭 링크면 읽기·쓰기 모두 거절하고 밖 파일을 바꾸지 않는다(리뷰 F-003, 개발자 모드가 필요하다).
        std::fs::write(outside.join("leaf.md"), OUTSIDE_TEXT).unwrap();
        std::os::windows::fs::symlink_file(outside.join("leaf.md"), home.join("leaf.md")).unwrap();
        assert_eq!(read_dest_bytes(&root, "leaf.md").unwrap_err().type_name(), "UnsafeDestPathError");
        assert_eq!(write_dest_text_keeping_newlines(&root, "leaf.md", "x").unwrap_err().type_name(), "UnsafeDestPathError");
        assert_eq!(std::fs::read_to_string(outside.join("leaf.md")).unwrap(), OUTSIDE_TEXT);
        std::fs::remove_file(home.join("leaf.md")).unwrap();
        let moved = plain(&d.path().join("moved"));
        std::fs::rename(&home, &moved).unwrap();
        link_folder(&home, &moved);
        assert_eq!(ensure_dest_dir(&root, "z").unwrap_err().type_name(), "DestRootSwappedError");
        assert_eq!(root.check_unchanged().unwrap_err().type_name(), "DestRootSwappedError");
        remove_link_folder(&home);
        std::fs::rename(&moved, &home).unwrap();
        root.check_unchanged().unwrap();
    }


    /// 지우기(R6-06 K2): 일반 파일만 지우고 빈 폴더는 남긴다. 지우는 대상을 넓히는 입력(`..`·절대 경로·`\`·`:`·빈 성분), 링크(끝 이름·
    /// 중간 폴더), 폴더, 없는 파일, 대소문자만 다른 이름은 거절하고 아무것도 지우지 않는다.
    #[test]
    fn remove_dest_file_removes_one_regular_file_and_refuses_widening_inputs() {
        let d = TempDir::new();
        let home = d.path().join("home");
        let outside = d.path().join("outside");
        std::fs::create_dir_all(home.join("wiki").join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(home.join("wiki").join("old.md"), "옛\n").unwrap();
        std::fs::write(home.join("wiki").join("Keep.md"), "남김\n").unwrap();
        std::fs::write(outside.join("old.md"), OUTSIDE_TEXT).unwrap();
        let root = DestRoot::pin(&home).unwrap();
        for bad in ["../outside/old.md", "/etc/x", "wiki\\old.md", "C:x", "wiki//old.md", "./wiki/old.md", "wiki/./old.md", ""] {
            assert_eq!(remove_dest_file(&root, bad).unwrap_err().type_name(), "UnsafeDestPathError", "{bad}");
        }
        assert!(remove_dest_file(&root, "wiki/sub").unwrap_err().type_name() == "UnsafeDestPathError");
        assert!(remove_dest_file(&root, "wiki/none.md").unwrap_err().is_absent());
        assert_eq!(remove_dest_file(&root, "wiki/keep.md").unwrap_err().type_name(), if home.join("wiki").join("keep.md").exists() { "UnsafeDestPathError" } else { "FileNotFoundError" });
        link_folder(&home.join("linked"), &outside);
        assert_eq!(remove_dest_file(&root, "linked/old.md").unwrap_err().type_name(), "UnsafeDestPathError");
        assert_eq!(std::fs::read_to_string(outside.join("old.md")).unwrap(), OUTSIDE_TEXT);
        remove_link_folder(&home.join("linked"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.join("old.md"), home.join("wiki").join("leaf.md")).unwrap();
            assert_eq!(remove_dest_file(&root, "wiki/leaf.md").unwrap_err().type_name(), "UnsafeDestPathError");
            assert!(std::fs::symlink_metadata(home.join("wiki").join("leaf.md")).is_ok() && outside.join("old.md").exists());
        }
        remove_dest_file(&root, "wiki/old.md").unwrap();
        assert!(!home.join("wiki").join("old.md").exists() && home.join("wiki").join("sub").is_dir());
        assert_eq!(std::fs::read_to_string(home.join("wiki").join("Keep.md")).unwrap(), "남김\n");
    }
}
