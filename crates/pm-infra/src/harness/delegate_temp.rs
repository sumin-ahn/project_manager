//! 위임 시도의 격리 임시 폴더와 opencode 전달 폴더 (Python `infra/harness/delegate_temp.py`).
//!
//! 읽기 역할 시도마다 `<홈>/.project_manager/.local/tmp/`(opencode 는 그 아래 `opencode/`)에 `pm_delegate_read_<pid>_<16진 12자>`
//! 폴더를 배타로 만든다. Unix 는 임시 뿌리를 링크를 따라가지 않고 열어 그 기술자 기준으로 만들고 지우며(`fs::force_rmtree_at`),
//! Windows 는 경로로 만들고 소유자 전용 ACL 을 건다. 만든 직후의 정체성을 적어 두고 정리 때 같을 때만 지운다. opencode 시도는 작업
//! 폴더 안 `.project_manager/.local/delegate/pm_delegate_<pid>_<16진 32자>/` 에 `.gitignore`(`*`)와 `prompt.md` 를 배타·0600 으로
//! 쓴다. 정리 실패는 경고 한 줄을 쓰고 잔재 사유로 돌려준다(격리 폴더) — 부르는 쪽이 시도를 실패로 바꾼다.

use crate::ctx::Ctx;
use crate::fs::{AccessRestrictionError, FsError};
use crate::out::Out;
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_run_rules::{read_tmp_harness, READ_TMP_PREFIX, READ_TMP_SUFFIX_HEX};
use pm_core::exit::EngineError;
use pm_core::home::Home;
#[cfg(unix)]
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

/// opencode 전달 폴더의 작업 폴더 기준 자리와 자기 숨김 파일.
const OPENCODE_TRANSPORT_REL_DIR: [&str; 3] = [".project_manager", ".local", "delegate"];
pub const OPENCODE_TRANSPORT_IGNORE: &str = ".gitignore";
const OPENCODE_TRANSPORT_IGNORE_BODY: &str = "*\n";
const OPENCODE_TRANSPORT_PROMPT: &str = "prompt.md";
const OPENCODE_TRANSPORT_ATTEMPT_PREFIX: &str = "pm_delegate_";
/// 검토 범위 밖 판정의 접두 — clone 로컬 실행 자리(gitignore·남은 변경 집계·pytest 수집이 이미 빼는 접두).
const LOCAL_RUNTIME_PREFIX_PARTS: [&str; 2] = [".project_manager", ".local"];
#[cfg(unix)]
const PRIVATE_DIR_MODE: u32 = 0o700;
#[cfg(unix)]
const PRIVATE_FILE_MODE: u32 = 0o600;

/// 격리 폴더를 안전하게 만드는 수단. Unix 는 폴더 기술자, Windows 는 소유자 전용 ACL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadTmpStrategy {
    Fd,
    OwnerAcl,
}

impl ReadTmpStrategy {
    pub const CURRENT: ReadTmpStrategy = if cfg!(unix) { ReadTmpStrategy::Fd } else { ReadTmpStrategy::OwnerAcl };
}

/// 항목 정체성 — Unix (장치, inode), Windows (볼륨 번호, 파일 번호).
type Identity = (u64, u128);

fn identity_text(identity: Identity) -> String {
    format!("({}, {})", identity.0, identity.1)
}

/// 이 시도가 만든 opencode 공유 부모(`opencode/`) — 정리 때 생성 정체성이 그대로이고 비었으면 지운다.
#[derive(Debug)]
struct CreatedParent {
    #[cfg(unix)]
    name: OsString,
    path: PathBuf,
    identity: Identity,
}

/// 읽기 역할 시도 하나가 가진 격리 폴더.
#[derive(Debug)]
pub struct ReadRoleTemp {
    /// 격리 폴더(권한 근거, `TMPDIR`).
    pub path: PathBuf,
    /// 쓰기 자리(codex·claude 는 `path`, opencode 는 그 아래 `opencode/`).
    pub writable_path: PathBuf,
    identity: Identity,
    created_parent: Option<CreatedParent>,
    /// 임시 뿌리 기술자와 (opencode) 하네스 부모 기술자. 격리 폴더의 부모는 뒤의 것이 있으면 그것이다.
    #[cfg(unix)]
    root_fd: std::os::fd::OwnedFd,
    #[cfg(unix)]
    parent_fd: Option<std::os::fd::OwnedFd>,
}

impl ReadRoleTemp {
    #[cfg(unix)]
    fn attempt_parent(&self) -> &std::os::fd::OwnedFd {
        self.parent_fd.as_ref().unwrap_or(&self.root_fd)
    }

    #[cfg(unix)]
    fn attempt_name(&self) -> &OsStr {
        self.path.file_name().unwrap_or_default()
    }
}

#[cfg(test)]
impl ReadRoleTemp {
    /// 시험용 — 만들지 않은 경로로 값만 세운다(정리는 부르지 않는다). Unix 기술자는 그 부모 폴더다.
    pub(crate) fn detached(path: &Path, writable: &Path) -> ReadRoleTemp {
        Self::detached_at(path, writable, path.parent().unwrap())
    }

    /// 시험용 — 기술자를 `anchor` 폴더로 세운다(경로가 이 기계에 없어도 된다).
    pub(crate) fn detached_at(path: &Path, writable: &Path, anchor: &Path) -> ReadRoleTemp {
        let _ = anchor;
        ReadRoleTemp {
            path: path.to_path_buf(),
            writable_path: writable.to_path_buf(),
            identity: (0, 0),
            created_parent: None,
            #[cfg(unix)]
            root_fd: crate::unix_sys::open_dir_nofollow(anchor).unwrap(),
            #[cfg(unix)]
            parent_fd: None,
        }
    }
}

/// opencode `--file` 경로와 이 시도가 만든 생성물의 소유 묶음.
#[derive(Debug)]
pub struct TransportPrompt {
    /// `<sandbox>/.project_manager/.local/delegate/<시도>/prompt.md`(글자 경로).
    pub path: PathBuf,
    /// 작업 폴더의 글자 절대 경로.
    pub sandbox: PathBuf,
    pub prompt_created: bool,
    pub ignore_created: bool,
    /// 띄우기 직전 재확인 결과(`lexical`), 사전 거부면 `fail-closed`.
    pub launch_binding_mode: Option<&'static str>,
}

/// 배타 쓰기 실패와 되돌리기가 남긴 경로(지우지 못했으면, 없어서 못 지운 것은 빼고).
#[derive(Debug)]
pub struct ExclusiveWriteError {
    pub failure: ExclusiveWriteFailure,
    pub residual: Option<PathBuf>,
}

#[derive(Debug)]
pub enum ExclusiveWriteFailure {
    /// 이름이 이미 있다(Python `FileExistsError`). 아무것도 만들지 않았다.
    Exists(io::Error),
    /// 만들기·쓰기 실패(링크 거절 `ELOOP` 포함).
    Io(io::Error),
    /// 소유자 전용 제한 실패.
    Restrict(AccessRestrictionError),
    /// 제한 도구 시간 초과 등.
    Engine(EngineError),
}

impl ExclusiveWriteError {
    fn bare(failure: ExclusiveWriteFailure) -> ExclusiveWriteError {
        ExclusiveWriteError { failure, residual: None }
    }
}

impl std::fmt::Display for ExclusiveWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.failure {
            ExclusiveWriteFailure::Exists(error) | ExclusiveWriteFailure::Io(error) => {
                write!(f, "{}", crate::fs::os_error_text(error))
            }
            ExclusiveWriteFailure::Restrict(error) => write!(f, "{error}"),
            ExclusiveWriteFailure::Engine(error) => write!(f, "{}", error.detail),
        }
    }
}

impl From<ExclusiveWriteError> for EngineError {
    fn from(error: ExclusiveWriteError) -> Self {
        match error.failure {
            ExclusiveWriteFailure::Exists(error) | ExclusiveWriteFailure::Io(error) => {
                EngineError::new(crate::fs::io_type_name(&error), crate::fs::os_error_text(&error))
            }
            ExclusiveWriteFailure::Restrict(error) => error.into(),
            ExclusiveWriteFailure::Engine(error) => error,
        }
    }
}

/// opencode 전달 폴더 준비 실패.
#[derive(Debug)]
pub enum TransportError {
    /// 시도 폴더가 이미 있다(Python `FileExistsError`, 숨기거나 다시 쓰지 않는다). 둘째 값은 그 폴더다.
    Exists(io::Error, PathBuf),
    Delegate(DelegateError),
    /// 전달 파일 배타 쓰기 실패.
    Write(ExclusiveWriteError),
    Engine(EngineError),
}

impl From<DelegateError> for TransportError {
    fn from(error: DelegateError) -> Self {
        TransportError::Delegate(error)
    }
}

impl From<EngineError> for TransportError {
    fn from(error: EngineError) -> Self {
        TransportError::Engine(error)
    }
}

// ── 경로 검사 ───────────────────────────────────────────────────────────

/// 경로 마디 비교로 `child` 가 `root` 아래(같거나 하위)인가 — 아래면 남은 마디 수. Windows 는 마디를 소문자로 견준다(Python
/// `PureWindowsPath`).
fn relative_depth(root: &Path, child: &Path) -> Option<usize> {
    let fold = |component: std::path::Component<'_>| {
        let text = component.as_os_str().to_string_lossy().into_owned();
        if cfg!(windows) { text.to_lowercase() } else { text }
    };
    let root: Vec<String> = root.components().map(fold).collect();
    let child: Vec<String> = child.components().map(fold).collect();
    (child.len() >= root.len() && child[..root.len()] == root[..]).then(|| child.len() - root.len())
}

/// `Path.resolve()`(엄격하지 않음). 상대 경로는 이 프로세스 현재 폴더 기준이다(Python 과 같다).
fn resolved(path: &Path) -> Result<PathBuf, EngineError> {
    let absolute = std::path::absolute(path).map_err(|error| EngineError::from(FsError::io(error, path)))?;
    crate::paths::resolve_lenient(&absolute)
}

/// `_assert_attempt_child_path(root, child, label=)` — 실경로 기준으로 `child` 가 `root` 의 엄격한 하위인가.
pub fn assert_attempt_child_path(root: &Path, child: &Path, label: &str) -> Result<(), DelegateError> {
    let shown = crate::paths::display;
    let pair = resolved(root).and_then(|root_real| Ok((root_real, resolved(child)?)));
    let (root_real, child_real) = pair.map_err(|error| {
        DelegateError::new(format!(
            "{label} 실경로 해소 실패: root={} · child={}: {}: {}",
            shown(root),
            shown(child),
            error.kind,
            error.detail
        ))
    })?;
    match relative_depth(&root_real, &child_real) {
        Some(depth) if depth > 0 => Ok(()),
        _ => Err(DelegateError::new(format!(
            "{label} containment 위반: {} 는 {}의 strict child가 아님",
            shown(&child_real),
            shown(&root_real)
        ))),
    }
}

/// `_assert_opencode_transport_path(cwd, prompt_file)` — 공용 계약(`--file` 이 작업 폴더의 파일 하위)과 시도 공통 엄격한 하위 검사.
pub fn assert_opencode_transport_path(sandbox: &Path, prompt_file: &Path) -> Result<(), DelegateError> {
    crate::harness::contract::assert_opencode_prompt_in_cwd(sandbox, prompt_file).map_err(|error| DelegateError::new(error.to_string()))?;
    assert_attempt_child_path(sandbox, prompt_file, "opencode prompt 전달 사본")
}

/// `_assert_path_entry_not_symlink(path, label=)` — 경로 기준 만들기·전달 직전 항목이 링크가 아닌지 본다.
pub(crate) fn assert_path_entry_not_symlink(path: &Path, label: &str) -> Result<(), DelegateError> {
    let shown = crate::paths::display(path);
    let entry = std::fs::symlink_metadata(path)
        .map_err(|error| DelegateError::new(format!("{label} 경로 재검증 실패: {shown}: {}", FsError::io(error, path))))?;
    if entry.file_type().is_symlink() {
        return Err(DelegateError::new(format!("{label}가 symlink라 거부: {shown}")));
    }
    Ok(())
}

/// `_assert_read_tmp_outside_review_surface(attempt, cwd)` — 격리 자리가 검토 대상의 추적 범위 안이면 거부한다. 작업 폴더 안이어도
/// `.project_manager/.local/` 아래는 검토 범위가 아니다.
fn assert_read_tmp_outside_review_surface(attempt_path: &Path, cwd: &Path) -> Result<Result<(), DelegateError>, EngineError> {
    let cwd_real = match resolved(cwd) {
        Ok(path) => path,
        Err(error) => {
            return Ok(Err(DelegateError::new(format!(
                "read 역할 worktree 실경로 해소 실패: {}: {}",
                crate::paths::display(cwd),
                error.detail
            ))));
        }
    };
    let attempt_real = resolved(attempt_path)?;
    let Some(depth) = relative_depth(&cwd_real, &attempt_real) else { return Ok(Ok(())) };
    let parts: Vec<String> =
        attempt_real.components().skip(attempt_real.components().count() - depth).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if parts.len() >= LOCAL_RUNTIME_PREFIX_PARTS.len() && parts[..LOCAL_RUNTIME_PREFIX_PARTS.len()] == LOCAL_RUNTIME_PREFIX_PARTS {
        return Ok(Ok(()));
    }
    Ok(Err(DelegateError::new(format!(
        "read 역할 temp가 검토 범위 안으로 해소되어 거부: {} (worktree={})",
        crate::paths::display(&attempt_real),
        crate::paths::display(&cwd_real)
    ))))
}

// ── 격리 폴더 ───────────────────────────────────────────────────────────

/// `_read_tmp_root(home)` — 격리 자리의 뿌리(R4-03 `temp_root`, PM 홈 소유자 기준). 없으면 만든다.
pub fn read_tmp_root(home: &Home) -> Result<PathBuf, FsError> {
    crate::raw_output::temp_root(&crate::paths::local_owner_root(home))
}

/// `_read_tmp_attempt_name()` — `pm_delegate_read_<pid>_<16진 12자>`.
pub(crate) fn read_tmp_attempt_name() -> Result<String, EngineError> {
    let hex = crate::random::uuid4_hex()?;
    Ok(format!("{READ_TMP_PREFIX}{}_{}", std::process::id(), &hex[..READ_TMP_SUFFIX_HEX]))
}

/// `_read_tmp_parent(home, harness)` — (격리 폴더의 부모, 하네스 부모 이름). 뿌리는 실경로다.
pub(crate) fn read_tmp_parent(home: &Home, harness: &str) -> Result<(PathBuf, Option<&'static str>), EngineError> {
    let root = resolved(&read_tmp_root(home)?)?;
    let component = read_tmp_harness(harness).and_then(|row| row.parent_component);
    Ok(match component {
        Some(name) => (root.join(name), Some(name)),
        None => (root, None),
    })
}

/// 하네스의 쓰기 하위 폴더 이름.
pub(crate) fn writable_component(harness: &str) -> Option<&'static str> {
    read_tmp_harness(harness).and_then(|row| row.writable_component)
}

/// `_restrict_read_tmp_to_owner(path)` — 소유자 전용 접근. 걸지 못하면 격리되지 않은 폴더를 넘기지 않고 `DelegateError`.
#[cfg_attr(unix, allow(dead_code))]
fn restrict_read_tmp_to_owner(path: &Path, env: &crate::env::Env) -> Result<Result<(), DelegateError>, EngineError> {
    Ok(crate::fs::restrict_to_owner(path, env)?.map_err(|error| {
        DelegateError::new(format!(
            "read 역할 temp 소유자 전용 제한 실패: {}: {error} — 격리되지 않은 디렉터리를 쓰기 대상으로 넘기지 않습니다.",
            crate::paths::display(path)
        ))
    }))
}

/// 준비 단계 실패 — 안쪽 판정 실패(`DelegateError`)와 바깥 OS·엔진 실패.
pub(crate) enum StepFailure {
    Delegate(DelegateError),
    Engine(EngineError),
}

impl From<DelegateError> for StepFailure {
    fn from(error: DelegateError) -> Self {
        StepFailure::Delegate(error)
    }
}

impl From<EngineError> for StepFailure {
    fn from(error: EngineError) -> Self {
        StepFailure::Engine(error)
    }
}

pub(crate) fn engine_io(error: io::Error, path: &Path) -> StepFailure {
    StepFailure::Engine(FsError::io(error, path).into())
}

fn finish_create(outcome: Result<ReadRoleTemp, StepFailure>) -> Result<Result<ReadRoleTemp, DelegateError>, EngineError> {
    match outcome {
        Ok(temp) => Ok(Ok(temp)),
        Err(StepFailure::Delegate(error)) => Ok(Err(error)),
        Err(StepFailure::Engine(error)) => Err(error),
    }
}

/// `_create_read_role_temp(home, harness, cwd)` — 읽기 역할 시도의 격리 폴더(0700)를 만든다. 실패하면 만든 것을 되돌리고(지우지
/// 못하면 경고 한 줄) 원래 실패를 돌려준다. 판정 실패는 안쪽 `DelegateError`, OS 실패는 엔진 오류다.
pub fn create_read_role_temp(ctx: &Ctx, harness: &str, cwd: &Path) -> Result<Result<ReadRoleTemp, DelegateError>, EngineError> {
    let (temp_parent, parent_name) = read_tmp_parent(&ctx.home, harness)?;
    let temp_root = if parent_name.is_some() { temp_parent.parent().unwrap_or(&temp_parent).to_path_buf() } else { temp_parent.clone() };
    if !crate::fs::is_dir(&temp_root)? {
        return Ok(Err(DelegateError::new(format!("read 역할 임시 루트가 없음: {}", crate::paths::display(&temp_root)))));
    }
    let attempt_name = read_tmp_attempt_name()?;
    #[cfg(unix)]
    {
        finish_create(create_with_fd(ctx.out, harness, cwd, &temp_root, &temp_parent, parent_name, &attempt_name))
    }
    #[cfg(windows)]
    {
        finish_create(create_with_owner_acl(ctx, harness, cwd, &temp_root, &temp_parent, parent_name, &attempt_name))
    }
}

/// `_open_fixed_directory(path, label=)` — 경로를 본 뒤 링크를 따라가지 않고 열고 정체성이 같은지 본다.
#[cfg(unix)]
fn open_fixed_directory(path: &Path, label: &str) -> Result<std::os::fd::OwnedFd, DelegateError> {
    let shown = crate::paths::display(path);
    let unsafe_open = |error: io::Error| DelegateError::new(format!("{label}를 안전하게 열 수 없음: {shown}: {}", FsError::io(error, path)));
    let expected = std::fs::metadata(path).map_err(unsafe_open)?;
    let fd = crate::unix_sys::open_dir_nofollow(path).map_err(unsafe_open)?;
    let opened = crate::unix_sys::fstat_entry(&fd).map_err(unsafe_open)?;
    use std::os::unix::fs::MetadataExt;
    if (opened.dev, opened.ino) != (expected.dev(), expected.ino()) {
        return Err(DelegateError::new(format!("{label}가 검사 뒤 교체됨: {shown}")));
    }
    Ok(fd)
}

#[cfg(unix)]
fn fd_identity(entry: crate::unix_sys::EntryStat) -> Identity {
    (entry.dev, u128::from(entry.ino))
}

/// 폴더 기술자 수단(Unix). 뿌리 기술자 → (opencode) 하네스 부모 기술자 → 격리 폴더 `mkdirat` → 정체성 → 검사 → 쓰기 하위 폴더.
#[cfg(unix)]
fn create_with_fd(
    out: &Out,
    harness: &str,
    cwd: &Path,
    temp_root: &Path,
    temp_parent: &Path,
    parent_name: Option<&'static str>,
    attempt_name: &str,
) -> Result<ReadRoleTemp, StepFailure> {
    use crate::unix_sys::{fstat_entry, mkdir_at, open_dir_at, stat_at_nofollow};
    let attempt_path = temp_parent.join(attempt_name);
    let name = OsStr::new(attempt_name);
    let root_fd = open_fixed_directory(temp_root, "read 역할 임시 루트")?;
    let mut created_parent: Option<CreatedParent> = None;
    let mut parent_fd = None;
    if let Some(parent) = parent_name {
        let parent_os = OsStr::new(parent);
        let unsafe_parent = |error: io::Error| {
            DelegateError::new(format!(
                "read 역할 temp 부모가 symlink이거나 안전한 디렉터리가 아님: {}: {}",
                crate::paths::display(temp_parent),
                FsError::io(error, temp_parent)
            ))
        };
        let opened = match open_dir_at(&root_fd, parent_os) {
            Ok(fd) => fd,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match mkdir_at(&root_fd, parent_os, PRIVATE_DIR_MODE) {
                    Ok(()) => {
                        let entry = stat_at_nofollow(&root_fd, parent_os).map_err(|error| engine_io(error, temp_parent))?;
                        created_parent = Some(CreatedParent { name: parent_os.to_os_string(), path: temp_parent.to_path_buf(), identity: fd_identity(entry) });
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(engine_io(error, temp_parent)),
                }
                match open_dir_at(&root_fd, parent_os) {
                    Ok(fd) => fd,
                    Err(error) => {
                        rollback_parent(out, &root_fd, created_parent.as_ref());
                        return Err(engine_io(error, temp_parent));
                    }
                }
            }
            Err(error) => return Err(unsafe_parent(error).into()),
        };
        if let Some(created) = &created_parent {
            let current = fstat_entry(&opened).map_err(|error| engine_io(error, temp_parent))?;
            if fd_identity(current) != created.identity {
                rollback_parent(out, &root_fd, created_parent.as_ref());
                return Err(DelegateError::new(format!("read 역할 temp 부모가 생성 뒤 교체됨: {}", crate::paths::display(temp_parent))).into());
            }
        }
        parent_fd = Some(opened);
    }
    let mut temp = ReadRoleTemp {
        path: attempt_path.clone(),
        writable_path: attempt_path.clone(),
        identity: (0, 0),
        created_parent,
        root_fd,
        parent_fd,
    };
    if let Err(error) = mkdir_at(temp.attempt_parent(), name, PRIVATE_DIR_MODE) {
        rollback_parent(out, &temp.root_fd, temp.created_parent.as_ref());
        return Err(engine_io(error, &attempt_path));
    }
    match fill_attempt_with_fd(&mut temp, harness, cwd) {
        Ok(()) => Ok(temp),
        Err(failure) => {
            rollback_attempt_fd(out, &temp);
            rollback_parent(out, &temp.root_fd, temp.created_parent.as_ref());
            Err(failure)
        }
    }
}

/// 격리 폴더를 만든 뒤의 단계 — 정체성, 검사 둘, (opencode) 쓰기 하위 폴더.
#[cfg(unix)]
fn fill_attempt_with_fd(temp: &mut ReadRoleTemp, harness: &str, cwd: &Path) -> Result<(), StepFailure> {
    use crate::unix_sys::{fstat_entry, mkdir_at, open_dir_at, stat_at_nofollow};
    let name = temp.attempt_name().to_os_string();
    let entry = stat_at_nofollow(temp.attempt_parent(), &name).map_err(|error| engine_io(error, &temp.path))?;
    temp.identity = fd_identity(entry);
    let parent = temp.path.parent().unwrap_or(&temp.path).to_path_buf();
    assert_attempt_child_path(&parent, &temp.path, "read 역할 temp")?;
    assert_read_tmp_outside_review_surface(&temp.path, cwd)?.map_err(StepFailure::Delegate)?;
    if let Some(component) = writable_component(harness) {
        let attempt_fd = open_dir_at(temp.attempt_parent(), &name).map_err(|error| engine_io(error, &temp.path))?;
        let opened = fstat_entry(&attempt_fd).map_err(|error| engine_io(error, &temp.path))?;
        if fd_identity(opened) != temp.identity {
            return Err(DelegateError::new(format!("read 역할 temp가 생성 뒤 교체됨: {}", crate::paths::display(&temp.path))).into());
        }
        mkdir_at(&attempt_fd, OsStr::new(component), PRIVATE_DIR_MODE).map_err(|error| engine_io(error, &temp.path.join(component)))?;
        temp.writable_path = temp.path.join(component);
    }
    Ok(())
}

/// 만들다 실패한 격리 폴더를 정체성이 같을 때만 지운다. 지우지 못하면(이름 보기 실패 포함) 경고 한 줄.
#[cfg(unix)]
fn rollback_attempt_fd(out: &Out, temp: &ReadRoleTemp) {
    let name = temp.attempt_name();
    let outcome = crate::unix_sys::stat_at_nofollow(temp.attempt_parent(), name)
        .map_err(|error| FsError::io(error, &temp.path).to_string())
        .and_then(|entry| {
            if fd_identity(entry) == temp.identity {
                crate::fs::force_rmtree_at(temp.attempt_parent(), name, &temp.path).map_err(|error| error.to_string())
            } else {
                Ok(())
            }
        });
    if let Err(cause) = outcome {
        warn_read_tmp_cleanup_failure(out, &temp.path, &cause);
    }
}

/// 이 시도가 만든 하네스 부모를 정체성이 같고 비었을 때 지운다(없음·비지 않음·있음은 조용히 넘긴다).
#[cfg(unix)]
fn rollback_parent(out: &Out, root_fd: &std::os::fd::OwnedFd, created: Option<&CreatedParent>) {
    let Some(created) = created else { return };
    let current = match crate::unix_sys::stat_at_nofollow(root_fd, &created.name) {
        Ok(entry) => fd_identity(entry),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            if !quiet_parent_removal(&error) {
                warn_read_tmp_cleanup_failure(out, &created.path, &FsError::io(error, &created.path).to_string());
            }
            return;
        }
    };
    if current != created.identity {
        let cause = format!("temp 부모 생성 identity={}, 정리 identity={}", identity_text(created.identity), identity_text(current));
        warn_read_tmp_cleanup_failure(out, &created.path, &cause);
        return;
    }
    if let Err(error) = crate::unix_sys::unlink_at(root_fd, &created.name, true) {
        if !quiet_parent_removal(&error) {
            warn_read_tmp_cleanup_failure(out, &created.path, &FsError::io(error, &created.path).to_string());
        }
    }
}

/// 공유 부모 지우기의 없음·비지 않음·있음(겹친 시도가 쓰는 중) — 조용히 넘긴다.
fn quiet_parent_removal(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists)
}

/// 소유자 ACL 수단(Windows). 배타 만들기 + 링크 아님 확인 + 소유자 전용 ACL + 생성 정체성.
#[cfg(windows)]
fn create_with_owner_acl(
    ctx: &Ctx,
    harness: &str,
    cwd: &Path,
    temp_root: &Path,
    temp_parent: &Path,
    parent_name: Option<&'static str>,
    attempt_name: &str,
) -> Result<ReadRoleTemp, StepFailure> {
    let attempt_path = temp_parent.join(attempt_name);
    let mut created_parent = None;
    let mut temp = ReadRoleTemp { path: attempt_path.clone(), writable_path: attempt_path.clone(), identity: (0, 0), created_parent: None };
    let mut attempt_created = false;
    let outcome = (|| -> Result<(), StepFailure> {
        assert_path_entry_not_symlink(temp_root, "read 역할 임시 루트")?;
        if parent_name.is_some() {
            match std::fs::create_dir(temp_parent) {
                Ok(()) => {
                    restrict_read_tmp_to_owner(temp_parent, ctx.env)?.map_err(StepFailure::Delegate)?;
                    let identity = crate::fs::file_identity_nofollow(temp_parent).map_err(|error| engine_io(error, temp_parent))?;
                    created_parent = Some(CreatedParent { path: temp_parent.to_path_buf(), identity });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(DelegateError::new(format!(
                        "read 역할 temp 부모 생성 실패: {}: {}",
                        crate::paths::display(temp_parent),
                        FsError::io(error, temp_parent)
                    ))
                    .into());
                }
            }
            assert_path_entry_not_symlink(temp_parent, "read 역할 temp 부모")?;
        }
        std::fs::create_dir(&attempt_path).map_err(|error| {
            DelegateError::new(format!("read 역할 temp 생성 실패: {}: {}", crate::paths::display(&attempt_path), FsError::io(error, &attempt_path)))
        })?;
        attempt_created = true;
        assert_path_entry_not_symlink(&attempt_path, "read 역할 temp")?;
        restrict_read_tmp_to_owner(&attempt_path, ctx.env)?.map_err(StepFailure::Delegate)?;
        temp.identity = crate::fs::file_identity_nofollow(&attempt_path).map_err(|error| engine_io(error, &attempt_path))?;
        assert_attempt_child_path(temp_parent, &attempt_path, "read 역할 temp")?;
        assert_read_tmp_outside_review_surface(&attempt_path, cwd)?.map_err(StepFailure::Delegate)?;
        if let Some(component) = writable_component(harness) {
            let writable = attempt_path.join(component);
            std::fs::create_dir(&writable).map_err(|error| {
                DelegateError::new(format!("read 역할 쓰기 하위 디렉터리 생성 실패: {}: {}", crate::paths::display(&writable), FsError::io(error, &writable)))
            })?;
            restrict_read_tmp_to_owner(&writable, ctx.env)?.map_err(StepFailure::Delegate)?;
            temp.writable_path = writable;
        }
        Ok(())
    })();
    temp.created_parent = created_parent;
    match outcome {
        Ok(()) => Ok(temp),
        Err(failure) => {
            if attempt_created {
                if let Err(error) = crate::fs::force_rmtree(&attempt_path) {
                    warn_read_tmp_cleanup_failure(ctx.out, &attempt_path, &error.to_string());
                }
            }
            if let Some(created) = &temp.created_parent {
                cleanup_owned_parent_by_path(ctx.out, created);
            }
            Err(failure)
        }
    }
}

/// 경로 기준 공유 부모 정리(Windows).
#[cfg(windows)]
fn cleanup_owned_parent_by_path(out: &Out, created: &CreatedParent) {
    let current = match crate::fs::file_identity_nofollow(&created.path) {
        Ok(identity) => identity,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            if !quiet_parent_removal(&error) {
                warn_read_tmp_cleanup_failure(out, &created.path, &FsError::io(error, &created.path).to_string());
            }
            return;
        }
    };
    if current != created.identity {
        let cause = format!("temp 부모 생성 identity={}, 정리 identity={}", identity_text(created.identity), identity_text(current));
        warn_read_tmp_cleanup_failure(out, &created.path, &cause);
        return;
    }
    if let Err(error) = std::fs::remove_dir(&created.path) {
        if !quiet_parent_removal(&error) {
            warn_read_tmp_cleanup_failure(out, &created.path, &FsError::io(error, &created.path).to_string());
        }
    }
}

/// `_warn_read_tmp_cleanup_failure(path, exc)` — 경고 한 줄을 쓰고 같은 사유 글을 돌려준다.
pub(crate) fn warn_read_tmp_cleanup_failure(out: &Out, path: &Path, cause: &str) -> String {
    let reason = format!("read 역할 임시 디렉터리 정리 실패 — 잔존 가능 경로: {} · 오류: {cause}", crate::paths::display(path));
    out.err_line(&format!("경고: {reason}"));
    reason
}

/// `_cleanup_read_role_temp(read_tmp)` — 정체성을 다시 본 뒤 이 시도의 트리만 링크를 따라가지 않고 지운다. 이미 없으면 끝, 다른 폴더로
/// 바뀌었으면 지우지 않는다. 남겼으면 경고를 쓰고 사유를 돌려준다.
fn cleanup_read_role_temp(out: &Out, temp: ReadRoleTemp) -> Option<String> {
    let outcome: Result<(), String> = (|| {
        #[cfg(unix)]
        let current = match crate::unix_sys::stat_at_nofollow(temp.attempt_parent(), temp.attempt_name()) {
            Ok(entry) => Some(fd_identity(entry)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(FsError::io(error, &temp.path).to_string()),
        };
        #[cfg(windows)]
        let current = match crate::fs::file_identity_nofollow(&temp.path) {
            Ok(identity) => Some(identity),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(FsError::io(error, &temp.path).to_string()),
        };
        if let Some(current) = current {
            if current != temp.identity {
                return Err(format!("생성 identity={}, 정리 identity={}", identity_text(temp.identity), identity_text(current)));
            }
            #[cfg(unix)]
            crate::fs::force_rmtree_at(temp.attempt_parent(), temp.attempt_name(), &temp.path).map_err(|error| error.to_string())?;
            #[cfg(windows)]
            crate::fs::force_rmtree(&temp.path).map_err(|error| error.to_string())?;
        }
        if let Some(created) = &temp.created_parent {
            #[cfg(unix)]
            rollback_parent(out, &temp.root_fd, Some(created));
            #[cfg(windows)]
            cleanup_owned_parent_by_path(out, created);
        }
        Ok(())
    })();
    outcome.err().map(|cause| warn_read_tmp_cleanup_failure(out, &temp.path, &cause))
}

/// `_warn_transport_cleanup_failure` — 전달 폴더 정리 실패 경고(결과는 바꾸지 않는다).
fn warn_transport_cleanup_failure(out: &Out, path: &Path, cause: &str, action: &str) {
    out.err_line(&format!("경고: opencode {action} 실패 — 잔존 가능 경로: {} · 오류: {cause}", crate::paths::display(path)));
}

/// `_cleanup_attempt_transport(prompt, read_tmp)` — 격리 폴더를 먼저, 전달 폴더를 다음에 정리한다. 전달 파일 지우기가 실패하면 자기 숨김
/// `.gitignore` 를 남긴다. 성공하면 `.gitignore` → 빈 부모를 작업 폴더까지 거꾸로 지운다(없음·비지 않음·있음은 조용히 넘김). 돌려주는 값은
/// 격리 폴더 잔재 사유다(경고는 이미 썼다).
pub fn cleanup_attempt_transport(prompt: Option<TransportPrompt>, read_tmp: Option<ReadRoleTemp>, out: &Out) -> Option<String> {
    let residue = read_tmp.and_then(|temp| cleanup_read_role_temp(out, temp));
    let Some(mut prompt) = prompt else { return residue };
    let mut cleanup_structure = true;
    if prompt.prompt_created {
        match std::fs::remove_file(&prompt.path) {
            Ok(()) => prompt.prompt_created = false,
            Err(error) => {
                warn_transport_cleanup_failure(out, &prompt.path, &FsError::io(error, &prompt.path).to_string(), "합성 프롬프트 삭제");
                cleanup_structure = false;
            }
        }
    }
    let attempt_dir = prompt.path.parent().unwrap_or(&prompt.sandbox).to_path_buf();
    if cleanup_structure && prompt.ignore_created {
        let ignore = attempt_dir.join(OPENCODE_TRANSPORT_IGNORE);
        match std::fs::remove_file(&ignore) {
            Ok(()) => prompt.ignore_created = false,
            Err(error) => {
                warn_transport_cleanup_failure(out, &ignore, &FsError::io(error, &ignore).to_string(), "자기-은닉 ignore 삭제");
                cleanup_structure = false;
            }
        }
    }
    if cleanup_structure {
        for folder in prompt.path.ancestors().skip(1) {
            if folder == prompt.sandbox || !folder.starts_with(&prompt.sandbox) {
                break;
            }
            if let Err(error) = std::fs::remove_dir(folder) {
                if !quiet_parent_removal(&error) {
                    warn_transport_cleanup_failure(out, folder, &FsError::io(error, folder).to_string(), "전달 디렉터리 정리");
                }
            }
        }
    }
    residue
}

// ── 배타 쓰기와 전달 폴더 ────────────────────────────────────────────────

/// `_portable_exclusive_write(path, content)` — `O_EXCL`·0600(Unix 는 `O_NOFOLLOW` 도)으로 새 파일을 쓰고 소유자 전용으로 제한한다. 만든
/// 뒤 실패하면 지우고, 지우지 못하면(없음 빼고) 경고 한 줄과 남은 경로를 오류에 싣는다.
pub fn exclusive_write(target: &Path, content: &str, env: &crate::env::Env, out: &Out) -> Result<(), ExclusiveWriteError> {
    exclusive_write_with(target, content, env, out, &mut write_all, &mut remove_file)
}

/// 쓰기와 되돌리기 지우기를 바꿔 끼울 수 있는 몸통(시험이 실패를 넣는 자리, 공개 함수는 실제 동작을 넘긴다).
fn exclusive_write_with(
    target: &Path,
    content: &str,
    env: &crate::env::Env,
    out: &Out,
    write: &mut dyn FnMut(&mut std::fs::File, &str) -> io::Result<()>,
    unlink: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> Result<(), ExclusiveWriteError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(PRIVATE_FILE_MODE).custom_flags(libc_nofollow());
    }
    let mut file = match options.open(target) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(ExclusiveWriteError::bare(ExclusiveWriteFailure::Exists(error))),
        Err(error) => return Err(ExclusiveWriteError::bare(ExclusiveWriteFailure::Io(error))),
    };
    let failure = match write(&mut file, content) {
        Err(error) => Some(ExclusiveWriteFailure::Io(error)),
        Ok(()) => {
            drop(file);
            match crate::fs::restrict_to_owner(target, env) {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(ExclusiveWriteFailure::Restrict(error)),
                Err(error) => Some(ExclusiveWriteFailure::Engine(error)),
            }
        }
    };
    let Some(failure) = failure else { return Ok(()) };
    let mut residual = None;
    if let Err(error) = unlink(target) {
        if error.kind() != io::ErrorKind::NotFound {
            residual = Some(target.to_path_buf());
        }
        warn_transport_cleanup_failure(out, target, &FsError::io(error, target).to_string(), "쓰기 실패 롤백 삭제");
    }
    Err(ExclusiveWriteError { failure, residual })
}

#[cfg(unix)]
fn libc_nofollow() -> i32 {
    crate::unix_sys::O_NOFOLLOW
}

/// `_save_opencode_transport_prompt(cwd, prompt)` — 합성 프롬프트의 opencode 전달 사본을 작업 폴더 안 새 시도 폴더에 쓴다.
pub fn save_opencode_transport_prompt(ctx: &Ctx, cwd: &Path, prompt: &str) -> Result<TransportPrompt, TransportError> {
    let attempt = format!("{OPENCODE_TRANSPORT_ATTEMPT_PREFIX}{}_{}", std::process::id(), crate::random::uuid4_hex()?);
    save_opencode_transport_prompt_named(ctx, cwd, prompt, &attempt, &mut write_all, &mut remove_file)
}

fn write_all(file: &mut std::fs::File, text: &str) -> io::Result<()> {
    io::Write::write_all(file, text.as_bytes())
}

fn remove_file(path: &Path) -> io::Result<()> {
    std::fs::remove_file(path)
}

/// 시도 폴더 이름과 전달 파일 쓰기·되돌리기 지우기를 받는 몸통(시험이 이미 있는 이름과 쓰기 실패를 넣는 자리, 공개 함수는 실제 이름과
/// 실제 동작을 넘긴다).
fn save_opencode_transport_prompt_named(
    ctx: &Ctx,
    cwd: &Path,
    prompt: &str,
    attempt: &str,
    write: &mut dyn FnMut(&mut std::fs::File, &str) -> io::Result<()>,
    unlink: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> Result<TransportPrompt, TransportError> {
    let sandbox = crate::paths::normalize_absolute(&std::path::absolute(cwd).map_err(|error| EngineError::from(FsError::io(error, cwd)))?);
    let shown = crate::paths::display(&sandbox);
    let sandbox_real = crate::paths::resolve_lenient(&sandbox).map_err(|error| {
        DelegateError::new(format!("opencode 작업 폴더 실경로 해소 실패: {shown}: {}: {}", error.kind, error.detail))
    })?;
    if !crate::fs::is_dir(&sandbox_real).map_err(EngineError::from)? {
        return Err(DelegateError::new(format!("opencode 작업 폴더가 없음: {shown}")).into());
    }
    let attempt_dir = OPENCODE_TRANSPORT_REL_DIR.iter().fold(sandbox.clone(), |path, part| path.join(part)).join(attempt);
    let dest = attempt_dir.join(OPENCODE_TRANSPORT_PROMPT);
    assert_opencode_transport_path(&sandbox, &dest)?;
    let mut transport =
        TransportPrompt { path: dest.clone(), sandbox: sandbox.clone(), prompt_created: false, ignore_created: false, launch_binding_mode: None };
    let mut current = sandbox.clone();
    for part in OPENCODE_TRANSPORT_REL_DIR.iter().copied().chain(std::iter::once(attempt)) {
        current.push(part);
        if let Err(error) = create_private_dir(&current) {
            if error.kind() == io::ErrorKind::AlreadyExists {
                if current == attempt_dir {
                    return Err(TransportError::Exists(error, current.clone()));
                }
                continue;
            }
            return Err(DelegateError::new(format!(
                "opencode prompt 전달 디렉터리 생성 실패: {}: {}",
                crate::paths::display(&current),
                FsError::io(error, &current)
            ))
            .into());
        }
    }
    let ignore = attempt_dir.join(OPENCODE_TRANSPORT_IGNORE);
    let written = (|| -> Result<(), TransportError> {
        assert_path_entry_not_symlink(&attempt_dir, "opencode prompt 전달 부모")?;
        exclusive_write_with(&ignore, OPENCODE_TRANSPORT_IGNORE_BODY, ctx.env, ctx.out, write, unlink).map_err(|error| {
            transport.ignore_created = error.residual.as_deref() == Some(ignore.as_path());
            TransportError::Write(error)
        })?;
        transport.ignore_created = true;
        exclusive_write_with(&dest, prompt, ctx.env, ctx.out, write, unlink).map_err(|error| {
            transport.prompt_created = error.residual.as_deref() == Some(dest.as_path());
            TransportError::Write(error)
        })?;
        transport.prompt_created = true;
        Ok(())
    })();
    match written {
        Ok(()) => Ok(transport),
        Err(error) => {
            cleanup_attempt_transport(Some(transport), None, ctx.out);
            Err(error)
        }
    }
}

/// 0700 폴더 하나(이미 있으면 `AlreadyExists`).
fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, PRIVATE_DIR_MODE);
        builder.create(path)
    }
    #[cfg(windows)]
    {
        std::fs::DirBuilder::new().create(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::scripted::ScriptedGit;
    use crate::harness::delegate_fixture::Fixture;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    const INTENDED_WRITE_FAILURE: &str = "의도한 쓰기 실패";

    fn failing_write(_file: &mut std::fs::File, _text: &str) -> io::Result<()> {
        Err(io::Error::other(INTENDED_WRITE_FAILURE))
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// 권한이 지우기를 막는 환경인가(root 면 권한 시험이 아무것도 보지 못한다).
    #[cfg(unix)]
    fn require_enforced_permissions(scratch: &Path) {
        let probe = scratch.join("enforce-probe");
        std::fs::create_dir_all(probe.join("inner")).unwrap();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o500)).unwrap();
        let removed = std::fs::remove_dir(probe.join("inner"));
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&probe).unwrap();
        assert!(removed.is_err(), "권한이 지우기를 막지 않는 환경(root 등)");
    }

    fn sandbox(fixture: &Fixture) -> PathBuf {
        let path = fixture.dir.path().join("sandbox");
        std::fs::create_dir(&path).unwrap();
        path
    }

    fn save_named(fixture: &Fixture, cwd: &Path, prompt: &str, attempt: &str) -> Result<TransportPrompt, TransportError> {
        let git = ScriptedGit::new();
        let ctx = fixture.ctx(&git);
        save_opencode_transport_prompt_named(&ctx, cwd, prompt, attempt, &mut write_all, &mut remove_file)
    }

    fn save(fixture: &Fixture, cwd: &Path, prompt: &str) -> TransportPrompt {
        let git = ScriptedGit::new();
        save_opencode_transport_prompt(&fixture.ctx(&git), cwd, prompt).unwrap()
    }

    /// Python `test_opencode_transport_copy_non_repo_is_o_excl_0600`·`test_opencode_existing_attempt_directory_fails_loud`.
    #[test]
    fn transport_copy_is_exclusive_and_private() {
        let fixture = Fixture::new();
        let cwd = sandbox(&fixture);
        let transport = save_named(&fixture, &cwd, "합성 프롬프트", "pm_delegate_1_fixed").unwrap();
        assert_eq!(transport.path.parent().unwrap().parent().unwrap(), cwd.join(".project_manager/.local/delegate"));
        assert_eq!(transport.path.file_name().unwrap(), "prompt.md");
        assert_eq!(std::fs::read_to_string(transport.path.with_file_name(".gitignore")).unwrap(), "*\n");
        assert_eq!(std::fs::read_to_string(&transport.path).unwrap(), "합성 프롬프트");
        #[cfg(unix)]
        assert_eq!(mode(&transport.path), 0o600);
        let again = save_named(&fixture, &cwd, "덮어쓰기 금지", "pm_delegate_1_fixed").unwrap_err();
        assert!(matches!(again, TransportError::Exists(_, ref path) if path == transport.path.parent().unwrap()));
        assert_eq!(std::fs::read_to_string(&transport.path).unwrap(), "합성 프롬프트");
        assert_eq!(cleanup_attempt_transport(Some(transport), None, &fixture.out), None);
        assert!(!cwd.join(".project_manager").exists());
        // 다른 쪽이 먼저 만든 시도 폴더는 숨기거나 다시 쓰지 않는다.
        let taken = cwd.join(".project_manager/.local/delegate/pm_delegate_1_taken");
        std::fs::create_dir_all(&taken).unwrap();
        std::fs::write(taken.join("sentinel.txt"), "keep").unwrap();
        assert!(matches!(save_named(&fixture, &cwd, "x", "pm_delegate_1_taken"), Err(TransportError::Exists(..))));
        assert_eq!(std::fs::read_to_string(taken.join("sentinel.txt")).unwrap(), "keep");
        assert!(!taken.join("prompt.md").exists());
    }

    /// Python `test_portable_exclusive_write_collision_preserves_existing_file`·`test_portable_exclusive_write_success_path_unchanged`.
    #[test]
    fn exclusive_write_collision_preserves_existing_file() {
        let fixture = Fixture::new();
        let target = fixture.dir.path().join("exclusive.txt");
        exclusive_write(&target, "original", &fixture.env, &fixture.out).unwrap();
        let error = exclusive_write(&target, "replacement", &fixture.env, &fixture.out).unwrap_err();
        assert!(matches!(error.failure, ExclusiveWriteFailure::Exists(_)) && error.residual.is_none());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(fixture.stderr(), "");
    }

    /// Python `test_portable_exclusive_write_rollback_success_propagates_silently`·`test_opencode_transport_rollback_enoent_leaves_no_residual_marker`.
    #[test]
    fn exclusive_write_rollback_success_is_silent() {
        let fixture = Fixture::new();
        let target = fixture.dir.path().join("write-fails-unlink-ok.txt");
        let error = exclusive_write_with(&target, "content", &fixture.env, &fixture.out, &mut failing_write, &mut remove_file).unwrap_err();
        assert!(error.to_string().contains(INTENDED_WRITE_FAILURE));
        assert!(error.residual.is_none() && !target.exists());
        assert_eq!(fixture.stderr(), "");
        // 다른 쪽이 먼저 지워 없음으로 끝난 되돌리기는 남은 경로가 아니다.
        let gone = fixture.dir.path().join("enoent.txt");
        let mut unlink_then_missing = |path: &Path| {
            std::fs::remove_file(path)?;
            Err(io::Error::from(io::ErrorKind::NotFound))
        };
        let error = exclusive_write_with(&gone, "content", &fixture.env, &fixture.out, &mut failing_write, &mut unlink_then_missing).unwrap_err();
        assert!(error.residual.is_none() && !gone.exists());
    }

    /// Python `test_portable_exclusive_write_rollback_failure_warns_and_keeps_original_exception`.
    #[test]
    fn exclusive_write_rollback_failure_warns_and_keeps_original_error() {
        let fixture = Fixture::new();
        let target = fixture.dir.path().join("write-fails-unlink-fails.txt");
        let mut deny = |_: &Path| Err(io::Error::new(io::ErrorKind::PermissionDenied, "의도한 롤백 삭제 거부"));
        let error = exclusive_write_with(&target, "content", &fixture.env, &fixture.out, &mut failing_write, &mut deny).unwrap_err();
        assert!(matches!(&error.failure, ExclusiveWriteFailure::Io(inner) if inner.to_string() == INTENDED_WRITE_FAILURE));
        assert_eq!(error.residual.as_deref(), Some(target.as_path()));
        let warning = fixture.stderr();
        assert!(warning.contains(&crate::paths::display(&target)) && warning.contains("의도한 롤백 삭제 거부"), "{warning}");
        assert!(target.exists());
    }

    /// Python `test_opencode_transport_prompt_residual_retry_succeeds_cleans_everything`.
    #[test]
    fn prompt_residual_retry_succeeds_and_cleans_everything() {
        let fixture = Fixture::new();
        let cwd = sandbox(&fixture);
        let git = ScriptedGit::new();
        let ctx = fixture.ctx(&git);
        let mut writes = 0;
        let mut write = |file: &mut std::fs::File, text: &str| {
            writes += 1;
            if writes == 2 { failing_write(file, text) } else { write_all(file, text) }
        };
        let mut unlinks = 0;
        let mut unlink = |path: &Path| {
            if path.file_name().is_some_and(|name| name == "prompt.md") {
                unlinks += 1;
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "의도한 1차 롤백 삭제 거부"));
            }
            std::fs::remove_file(path)
        };
        let error = save_opencode_transport_prompt_named(&ctx, &cwd, "민감 프롬프트", "pm_delegate_1_a", &mut write, &mut unlink).unwrap_err();
        assert!(matches!(&error, TransportError::Write(inner) if inner.to_string().contains(INTENDED_WRITE_FAILURE)));
        assert_eq!(unlinks, 1);
        let warning = fixture.stderr();
        assert!(warning.contains("쓰기 실패 롤백 삭제 실패"));
        assert!(!warning.contains("합성 프롬프트 삭제 실패"));
        assert!(!cwd.join(".project_manager").exists());
    }

    /// Python `test_opencode_transport_ignore_residual_marks_ignore_created_for_retry`.
    #[test]
    fn ignore_residual_is_retried_by_cleanup() {
        let fixture = Fixture::new();
        let cwd = sandbox(&fixture);
        let git = ScriptedGit::new();
        let ctx = fixture.ctx(&git);
        let mut unlink = |path: &Path| -> io::Result<()> {
            if path.file_name().is_some_and(|name| name == OPENCODE_TRANSPORT_IGNORE) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "의도한 ignore 롤백 삭제 거부"));
            }
            std::fs::remove_file(path)
        };
        assert!(save_opencode_transport_prompt_named(&ctx, &cwd, "민감 프롬프트", "pm_delegate_1_b", &mut failing_write, &mut unlink).is_err());
        assert!(fixture.stderr().contains("의도한 ignore 롤백 삭제 거부"));
        assert!(!cwd.join(".project_manager").exists());
    }

    /// Python `test_opencode_transport_prompt_residual_retry_fails_preserves_ignore` — 쓰기 실패 때 시도 폴더를 읽기·탐색 전용으로
    /// 바꿔 되돌리기와 정리 재시도가 모두 실패하는 실제 조건을 만든다.
    #[cfg(unix)]
    #[test]
    fn prompt_residual_retry_failure_keeps_ignore() {
        let fixture = Fixture::new();
        require_enforced_permissions(fixture.dir.path());
        let cwd = sandbox(&fixture);
        let git = ScriptedGit::new();
        let ctx = fixture.ctx(&git);
        let attempt_dir = cwd.join(".project_manager/.local/delegate/pm_delegate_1_c");
        let mut writes = 0;
        let mut write = |file: &mut std::fs::File, text: &str| {
            writes += 1;
            if writes == 2 {
                std::fs::set_permissions(&attempt_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
                return failing_write(file, text);
            }
            write_all(file, text)
        };
        assert!(save_opencode_transport_prompt_named(&ctx, &cwd, "민감 프롬프트", "pm_delegate_1_c", &mut write, &mut remove_file).is_err());
        let prompt = attempt_dir.join("prompt.md");
        assert!(prompt.exists() && attempt_dir.join(OPENCODE_TRANSPORT_IGNORE).exists());
        let warning = fixture.stderr();
        assert!(warning.contains("쓰기 실패 롤백 삭제 실패") && warning.contains("합성 프롬프트 삭제 실패"), "{warning}");
        assert!(warning.contains(&crate::paths::display(&prompt)));
        std::fs::set_permissions(&attempt_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// Python `test_opencode_transport_prompt_success_path_unaffected_by_residual_signal`·`test_transport_keeps_unicode_prompt_and_removes_owned_files`.
    #[test]
    fn success_path_keeps_unicode_and_removes_owned_files() {
        let fixture = Fixture::new();
        let cwd = sandbox(&fixture);
        let prompt = "검토 대상\n공백과 한글 유지";
        let transport = save(&fixture, &cwd, prompt);
        assert!(transport.prompt_created && transport.ignore_created);
        assert_eq!(std::fs::read_to_string(&transport.path).unwrap(), prompt);
        let path = transport.path.clone();
        assert_eq!(cleanup_attempt_transport(Some(transport), None, &fixture.out), None);
        assert!(!path.exists() && !cwd.join(".project_manager").exists());
        assert_eq!(fixture.stderr(), "");
    }

    /// Python `test_opencode_send_rejects_symlink_parent`.
    #[cfg(unix)]
    #[test]
    fn launch_target_rejects_symlink_parent() {
        let fixture = Fixture::new();
        let cwd = sandbox(&fixture);
        let mut transport = save(&fixture, &cwd, "prepared prompt");
        let parent = transport.path.parent().unwrap().to_path_buf();
        let parked = parent.with_file_name(format!("{}-parked", parent.file_name().unwrap().to_string_lossy()));
        std::fs::rename(&parent, &parked).unwrap();
        std::os::unix::fs::symlink(&parked, &parent).unwrap();
        let error = crate::harness::delegate_transport::opencode_transport_launch_target(&mut transport, &[]).unwrap_err();
        assert!(error.message().contains("opencode prompt 전달 부모가 symlink라 거부"), "{}", error.message());
        assert_eq!(transport.launch_binding_mode, None);
        std::fs::remove_file(&parent).unwrap();
        std::fs::rename(&parked, &parent).unwrap();
        let (argv, sandbox_path) = crate::harness::delegate_transport::opencode_transport_launch_target(&mut transport, &["a".into()]).unwrap();
        assert_eq!((argv, sandbox_path, transport.launch_binding_mode), (vec!["a".to_string()], cwd.clone(), Some("lexical")));
        cleanup_attempt_transport(Some(transport), None, &fixture.out);
    }

    /// Python `test_opencode_transport_directory_creation_oserror_is_delegate_error` — `.project_manager` 를 파일로 두어 실제 실패.
    #[test]
    fn directory_creation_failure_is_delegate_error() {
        let fixture = Fixture::new();
        let cwd = sandbox(&fixture);
        std::fs::write(cwd.join(".project_manager"), "file").unwrap();
        let git = ScriptedGit::new();
        match save_opencode_transport_prompt(&fixture.ctx(&git), &cwd, "합성 프롬프트") {
            Err(TransportError::Delegate(error)) => assert!(error.message().starts_with("opencode prompt 전달 디렉터리 생성 실패: "), "{}", error.message()),
            other => panic!("{other:?}"),
        }
    }

    /// Python `test_opencode_transport_parent_and_files_have_private_modes`(S8).
    #[cfg(unix)]
    #[test]
    fn transport_parent_and_files_have_private_modes() {
        let fixture = Fixture::new();
        let cwd = sandbox(&fixture);
        let transport = save(&fixture, &cwd, "private prompt");
        for parent in [cwd.join(".project_manager"), cwd.join(".project_manager/.local"), cwd.join(".project_manager/.local/delegate"), transport.path.parent().unwrap().to_path_buf()] {
            assert_eq!(mode(&parent), 0o700, "{}", parent.display());
        }
        assert_eq!(mode(&transport.path), 0o600);
        assert_eq!(mode(&transport.path.with_file_name(".gitignore")), 0o600);
        cleanup_attempt_transport(Some(transport), None, &fixture.out);
    }

    /// Python `test_opencode_overlapping_transport_cleanup_removes_shared_skeleton_quietly`.
    #[test]
    fn overlapping_transport_cleanup_removes_shared_skeleton_quietly() {
        let fixture = Fixture::new();
        let cwd = sandbox(&fixture);
        let first = save(&fixture, &cwd, "첫 번째 합성 프롬프트");
        let second = save(&fixture, &cwd, "두 번째 합성 프롬프트");
        cleanup_attempt_transport(Some(first), None, &fixture.out);
        assert!(cwd.join(".project_manager/.local/delegate").is_dir());
        cleanup_attempt_transport(Some(second), None, &fixture.out);
        assert!(!cwd.join(".project_manager").exists());
        assert_eq!(fixture.stderr(), "");
    }

    fn create(fixture: &Fixture, harness: &str, cwd: &Path) -> Result<ReadRoleTemp, DelegateError> {
        let git = ScriptedGit::new();
        create_read_role_temp(&fixture.ctx(&git), harness, cwd).unwrap()
    }

    /// Python `test_read_role_temp_place_is_the_project_temp_root`.
    #[test]
    fn read_role_temp_place_is_the_project_temp_root() {
        let fixture = Fixture::new();
        let cwd = fixture.dir.path().join("worktree");
        std::fs::create_dir(&cwd).unwrap();
        let temp_root = read_tmp_root(&fixture.home).unwrap();
        for harness in ["codex", "claude", "opencode"] {
            let (temp_parent, component) = read_tmp_parent(&fixture.home, harness).unwrap();
            let expected_component = if harness == "opencode" { Some("opencode") } else { None };
            assert_eq!(component, expected_component);
            assert_eq!(temp_parent, expected_component.map_or(temp_root.clone(), |name| temp_root.join(name)));
            let temp = create(&fixture, harness, &cwd).unwrap();
            #[cfg(unix)]
            assert_eq!(mode(&temp.path), 0o700);
            assert!(!temp.path.symlink_metadata().unwrap().file_type().is_symlink());
            assert_eq!(temp.path.parent().unwrap(), temp_parent);
            let preamble = crate::harness::delegate_transport::retarget_exec_root_preamble(pm_core::platform::Os::CURRENT, &cwd, &temp.path, &temp.writable_path).unwrap();
            let writable = preamble.split("쓰기 가능 임시 경로: ").nth(1).unwrap().lines().next().unwrap();
            assert!(Path::new(writable).starts_with(&temp_root));
            let path = temp.path.clone();
            assert_eq!(cleanup_attempt_transport(None, Some(temp), &fixture.out), None);
            assert!(!path.exists());
        }
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
    }

    /// Python `test_read_role_temp_survives_a_cwd_that_owns_the_temp_root` — 역방향은 판정 함수 직접.
    #[test]
    fn read_role_temp_survives_a_cwd_that_owns_the_temp_root() {
        let fixture = Fixture::new();
        let temp = create(&fixture, "claude", fixture.root()).unwrap();
        assert!(temp.path.starts_with(fixture.root().join(".project_manager/.local")));
        cleanup_attempt_transport(None, Some(temp), &fixture.out);
        let tracked = fixture.root().join("scratch/pm_delegate_read_1_x");
        std::fs::create_dir_all(&tracked).unwrap();
        let error = assert_read_tmp_outside_review_surface(&tracked, fixture.root()).unwrap().unwrap_err();
        assert!(error.message().contains("검토 범위 안으로 해소되어 거부"));
    }

    /// Python `test_read_tmp_attempt_name_fits_the_windows_path_budget` — 사용자 이름 없는 같은 길이 경로.
    #[test]
    fn read_tmp_attempt_name_fits_the_windows_path_budget() {
        const WINDOWS_MAX_PATH: usize = 259;
        let windows_temp_root = r"C:\Users\abcde\project_manager_dev\.project_manager\.local\tmp";
        let tail = format!("pytest_full/popen-gw6/test_opencode_transport_prompt0/sandbox/.project_manager/.local/delegate/pm_delegate_1234567_{}/prompt.md", "a".repeat(32));
        let name = read_tmp_attempt_name().unwrap();
        assert!(windows_temp_root.len() + 1 + name.len() + 1 + tail.len() <= WINDOWS_MAX_PATH);
        assert!(name.starts_with(READ_TMP_PREFIX));
        assert_ne!(read_tmp_attempt_name().unwrap(), name);
    }

    /// Python `test_read_temp_uses_pm_owner_context`.
    #[test]
    fn read_temp_uses_pm_owner_context() {
        let dir = crate::tempdir::TempDir::new();
        let (code, owner) = (dir.path().join("code"), dir.path().join("owner"));
        std::fs::create_dir_all(&code).unwrap();
        std::fs::create_dir_all(owner.join(".project_manager/.local")).unwrap();
        let home = crate::paths::home_at(&code, Some(&owner), None).unwrap();
        let root = read_tmp_root(&home).unwrap();
        assert_eq!(root, home.local_dir.join("tmp"));
        assert!(!root.starts_with(&code));
    }

    /// 정체성이 바뀐(다른 폴더로 바꿔치기된) 격리 폴더는 지우지 않고 잔재 사유를 돌려준다(S7).
    #[test]
    fn swapped_read_tmp_is_not_removed_and_is_a_residue() {
        let fixture = Fixture::new();
        let cwd = fixture.dir.path().join("worktree");
        std::fs::create_dir(&cwd).unwrap();
        let temp = create(&fixture, "claude", &cwd).unwrap();
        let path = temp.path.clone();
        std::fs::rename(&path, path.with_file_name("moved-away")).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("keep"), "x").unwrap();
        let reason = cleanup_attempt_transport(None, Some(temp), &fixture.out).unwrap();
        assert!(reason.starts_with("read 역할 임시 디렉터리 정리 실패 — 잔존 가능 경로: ") && reason.contains("생성 identity="), "{reason}");
        assert!(path.join("keep").exists());
        assert!(fixture.stderr().contains(&format!("경고: {reason}")));
    }

    /// 하네스가 남긴 읽기 전용 하위 폴더도 정리가 지운다(Python `test_read_tmp_cleanup_removes_a_read_only_subtree` 의 정리 부분).
    #[cfg(unix)]
    #[test]
    fn cleanup_removes_a_read_only_subtree() {
        let fixture = Fixture::new();
        let cwd = fixture.dir.path().join("worktree");
        std::fs::create_dir(&cwd).unwrap();
        let temp = create(&fixture, "opencode", &cwd).unwrap();
        let locked = temp.writable_path.join("session");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("session.db"), "x").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let path = temp.path.clone();
        assert_eq!(cleanup_attempt_transport(None, Some(temp), &fixture.out), None);
        assert!(!path.exists());
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new(), "opencode 공유 부모도 비었으면 지운다");
    }

    /// Python `test_acl_platform_read_tmp_uses_shared_owner_and_delete_functions` — 실제 ACL 로 만들고 경로 지우기로 정리한다.
    #[cfg(windows)]
    #[test]
    fn acl_platform_read_tmp_uses_owner_acl_and_path_removal() {
        let fixture = Fixture::new();
        let cwd = fixture.dir.path().join("worktree");
        std::fs::create_dir(&cwd).unwrap();
        assert_eq!(ReadTmpStrategy::CURRENT, ReadTmpStrategy::OwnerAcl);
        let temp = create(&fixture, "opencode", &cwd).unwrap();
        std::fs::write(temp.writable_path.join("artifact"), "ok").unwrap();
        let path = temp.path.clone();
        assert_eq!(cleanup_attempt_transport(None, Some(temp), &fixture.out), None);
        assert!(!path.exists());
    }
}
