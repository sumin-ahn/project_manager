//! 위임 라운드 사본과 위임 라운드 기록의 저장 (Python `infra/delegate_copy_store.py`).
//!
//! 준비·돌려받기·놓기가 함께 쓰는 자리다: 확인을 거친 작업 폴더 값(`CopyCwd`), 기록 행 찾기·덧붙이기(기록 옆 `.lock` 배타
//! 잠금, 0600), 링크를 따라가지 않는 폴더 사슬과 배타 쓰기, 사본 루트 ignore 규칙 확인, 경로 대조, 사본·board 읽기, 빈 run-dir
//! 걷기, 묶음 run 행 고르기, 놓기의 생존 판정과 참고 글.
//!
//! 슬롯 폴더의 git 은 `CopyCwd::resolve` 의 슬롯 `.git` 확인 뒤에만 돈다(이 모듈의 공개 함수는 `&CopyCwd` 만 받는다).

use crate::ctx::Ctx;
use crate::delegate_copy_git::cluster_git;
use crate::delegate_records::{check_row, records, record_path, row_ticket_relative_dir, valid_discard_reason, TICKET_COPY_REL_ROOT};
use crate::fs::{append_atomic_mode, exclusive_file_lock, is_absent, is_file, read_text_keep_newlines, read_text_lossy, utf8_error_message, FsError};
use crate::git::GitRunner;
use crate::paths::{display, owning_pm_home, repo_root_for_cwd, resolve_lenient, PathError};
use crate::raw_output::{pid_is_alive, raw_records, raw_storage_paths};
use crate::worktree_pool::{slot_worktree_at, SlotOpError};
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_rounds::{
    ABANDON_ASSUME_DEAD_FLAG, TICKET_COPY_IGNORE_TRACKED_SOURCE, TICKET_COPY_POOL_IGNORE_RULE, TICKET_COPY_SPEC_NAME,
};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::round_rules::round_filename;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use regex::Regex;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// 기록 파일과 그 잠금 파일의 권한(Python `mode=0o600`).
pub const RECORD_FILE_MODE: u32 = 0o600;
/// 엔진이 만드는 사본 폴더의 권한.
pub const COPY_DIR_MODE: u32 = 0o700;
/// 쓸 수 있는 라운드 사본의 권한.
pub const COPY_FILE_MODE: u32 = 0o600;
/// 읽기 전용 입력(`spec.md`, `rounds/*.md`)의 권한.
pub const COPY_INPUT_MODE: u32 = 0o400;
const RECORD_LOCK_SUFFIX: &str = ".lock";
const LOCAL_DIR_PARTS: [&str; 2] = [".project_manager", ".local"];
const RECORD_DIR_LABEL: &str = "PM 위임 라운드 기록 디렉터리";
/// 티켓 자리 폴더 사슬의 라벨(Python `label="티켓 라운드 run-dir"`).
pub const RUN_DIR_LABEL: &str = "티켓 라운드 run-dir";

// ── 오류 ────────────────────────────────────────────────────────────────

/// 준비·돌려받기·놓기의 실패 — 위임 거절(`DelegateError`, 명령은 `오류: ticket <명령> 실패: {글}` 과 종료 1)과 처리하지 못한
/// 실패(엔진 오류 줄).
#[derive(Debug)]
pub enum CopyError {
    Delegate(DelegateError),
    Pm(PmError),
}

impl CopyError {
    pub(crate) fn delegate(message: impl Into<String>) -> CopyError {
        CopyError::Delegate(DelegateError::new(message))
    }

    /// 거절이면 그 값(시험·부르는 쪽 편의).
    pub fn refusal(&self) -> Option<&DelegateError> {
        match self {
            CopyError::Delegate(error) => Some(error),
            CopyError::Pm(_) => None,
        }
    }
}

impl std::fmt::Display for CopyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CopyError::Delegate(error) => f.write_str(error.message()),
            CopyError::Pm(PmError::Engine(error)) => write!(f, "{}: {}", error.kind, error.detail),
            CopyError::Pm(PmError::Reject(text)) => f.write_str(text),
        }
    }
}

impl From<DelegateError> for CopyError {
    fn from(error: DelegateError) -> Self {
        CopyError::Delegate(error)
    }
}

impl From<EngineError> for CopyError {
    fn from(error: EngineError) -> Self {
        CopyError::Pm(PmError::Engine(error))
    }
}

impl From<PmError> for CopyError {
    fn from(error: PmError) -> Self {
        CopyError::Pm(error)
    }
}

impl From<FsError> for CopyError {
    fn from(error: FsError) -> Self {
        CopyError::Pm(PmError::Engine(error.into()))
    }
}

impl From<crate::git::GitError> for CopyError {
    fn from(error: crate::git::GitError) -> Self {
        CopyError::Pm(PmError::Engine(error.into()))
    }
}

/// 소유 PM 홈 해소 실패 — Python 이 잡지 않는 예외라 그 이름의 엔진 오류다.
impl From<PathError> for CopyError {
    fn from(error: PathError) -> Self {
        let kind = error.type_name().to_string();
        match error {
            PathError::Engine(error) => error.into(),
            PathError::PmHome(inner) => EngineError::new(kind, inner.0).into(),
            PathError::TargetRepo(inner) => EngineError::new(kind, inner.0).into(),
        }
    }
}

/// 슬롯·검증 함수의 실패. 거절은 그 형 이름과 글의 엔진 오류다(이 티켓의 길에서는 Python 이 잡지 않는 예외다).
impl From<SlotOpError> for CopyError {
    fn from(error: SlotOpError) -> Self {
        match error {
            SlotOpError::Refused(refusal) => EngineError::new(refusal.type_name(), refusal.to_string()).into(),
            SlotOpError::Pm(error) => CopyError::Pm(error),
        }
    }
}

impl From<CopyError> for PmError {
    fn from(error: CopyError) -> Self {
        match error {
            CopyError::Delegate(error) => PmError::Engine(error.into()),
            CopyError::Pm(error) => error,
        }
    }
}

// ── 확인을 거친 작업 폴더 ────────────────────────────────────────────────

/// 준비·돌려받기·놓기가 받는 `--cwd`. 만들 때 (1) 절대 경로인지 (2) 대여 기록의 슬롯 폴더(또는 그 아래)면 `.git` 이 있는지(git
/// 0회) (3) git 작업 트리 뿌리(저장소 밖이면 그 폴더 자신)를 차례로 정한다. 이 값을 만들지 않고는 준비·돌려받기·놓기를 부를 수
/// 없으므로 슬롯 폴더의 git 은 언제나 확인 뒤에만 돈다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyCwd {
    given: PathBuf,
    repo_root: PathBuf,
}

impl CopyCwd {
    /// 절대 경로 확인 → 슬롯 `.git` 확인(`slot_worktree_at`, git 0회) → `repo_root_for_cwd`(첫 git).
    pub fn resolve(ctx: &Ctx, given: &Path) -> Result<CopyCwd, CopyError> {
        if !given.is_absolute() {
            return Err(CopyError::delegate("--cwd 는 절대경로여야 합니다"));
        }
        slot_worktree_at(given)?;
        let repo_root = repo_root_for_cwd(ctx.git, given)??;
        Ok(CopyCwd { given: given.to_path_buf(), repo_root })
    }

    pub fn given(&self) -> &Path {
        &self.given
    }

    /// Python `_repo_root_for_cwd(cwd)` 의 값(링크를 푼 작업 트리 뿌리).
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }
}

// ── 작은 도우미 ──────────────────────────────────────────────────────────

/// `home.local_dir.parent.parent` — 위임 라운드 기록과 board 상대 경로의 기준(풀지 않은 값).
pub(crate) fn pm_home_root(home: &Home) -> PathBuf {
    home.local_dir.parent().and_then(Path::parent).map_or_else(PathBuf::new, Path::to_path_buf)
}

/// `os.path.lexists(path)` — 없음·중간이 폴더 아님만 거짓이고 그 밖의 OS 오류는 엔진 오류다.
pub(crate) fn lexists(path: &Path) -> Result<bool, CopyError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path).into()),
    }
}

/// 상대 경로는 `ctx.cwd` 에 붙여(Python `Path.resolve()` 의 현재 폴더 기준) 링크를 푼다.
pub(crate) fn resolve_from(base: &Path, path: &Path) -> Result<PathBuf, CopyError> {
    if path.is_absolute() {
        Ok(resolve_lenient(path)?)
    } else {
        Ok(resolve_lenient(&base.join(path))?)
    }
}

/// `PurePath.as_posix()` 의 상대 경로 꼴.
pub(crate) fn as_posix(path: &Path) -> String {
    path.components().map(|component| component.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

/// Python f-string 의 `str(value)` — 기록 행 값을 글에 실을 때.
pub(crate) fn py_str(value: Option<&JValue>) -> String {
    match value {
        None | Some(JValue::Null) => "None".to_string(),
        Some(JValue::Str(text)) => text.clone(),
        Some(JValue::Int(number)) => number.to_string(),
        Some(JValue::BigInt(text)) => text.clone(),
        Some(JValue::Bool(flag)) => if *flag { "True" } else { "False" }.to_string(),
        Some(other) => pm_core::review::jrepr(other),
    }
}

/// 기록 행의 글 칸(형식 확인을 지난 행이라 필수 글 칸은 언제나 글이다).
pub(crate) fn row_text<'a>(row: &'a JValue, key: &str) -> &'a str {
    match row.get(key) {
        Some(JValue::Str(text)) => text,
        _ => "",
    }
}

/// 기록 행의 순번 칸. 형식 확인이 양의 정수만 받지만 `u64` 를 넘는 값은 기록 형식 오류다(설계 8.2절).
pub(crate) fn row_ordinal(row: &JValue, key: &str) -> Result<Option<u64>, CopyError> {
    match row.get(key) {
        None => Ok(None),
        Some(JValue::Int(number)) => u64::try_from(*number)
            .map(Some)
            .map_err(|_| CopyError::delegate(format!("위임 라운드 기록 값 형식 불일치: {key}={number}"))),
        Some(other) => Err(CopyError::delegate(format!("위임 라운드 기록 값 형식 불일치: {key}={}", py_str(Some(other))))),
    }
}

/// 필수 순번(`ordinal`).
pub(crate) fn required_ordinal(row: &JValue) -> Result<u64, CopyError> {
    row_ordinal(row, "ordinal")?.ok_or_else(|| CopyError::delegate("위임 라운드 기록 schema 불일치: ordinal"))
}

/// 키를 정렬한 객체(Python `sort_keys=True`). 키는 모두 ASCII 라 바이트 차례가 Python 차례와 같다.
pub(crate) fn sorted_row(row: &JValue) -> JValue {
    match row {
        JValue::Obj(pairs) => {
            let mut pairs = pairs.clone();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            JValue::Obj(pairs)
        }
        other => other.clone(),
    }
}

/// 행 객체에 키 하나를 넣거나 바꾼다(넣은 차례 보존).
pub(crate) fn set_key(row: &mut JValue, key: &str, value: JValue) {
    if let JValue::Obj(pairs) = row {
        match pairs.iter_mut().find(|(name, _)| name == key) {
            Some((_, slot)) => *slot = value,
            None => pairs.push((key.to_string(), value)),
        }
    }
}

// ── 기록 ────────────────────────────────────────────────────────────────

/// 기록 옆 `.lock` 배타 잠금 안에서 `body` 를 돌린다(덧붙이기와 다리의 기록 고치기가 함께 쓴다). 잠금을 쥔 채 다른 잠금을 잡지 않는다.
pub(crate) fn with_record_lock<T>(record: &Path, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
    let mut lock_name = record.as_os_str().to_os_string();
    lock_name.push(RECORD_LOCK_SUFFIX);
    exclusive_file_lock(Path::new(&lock_name), RECORD_FILE_MODE, body)
}

/// 기록 잠금 안에서 기록 전체를 원자 교체로 쓴다(새 파일 권한 0600, 임시 자리 `<기록>.tmp`).
pub(crate) fn replace_record(record: &Path, bytes: &[u8]) -> Result<(), FsError> {
    let mut temp = record.as_os_str().to_os_string();
    temp.push(".tmp");
    crate::fs::replace_via_temp(record, Path::new(&temp), bytes, RECORD_FILE_MODE)
}

/// `_append_delegate_rounds_record(home, row)` — 0600 기록에 한 행을 덧붙인다(기존 바이트 그대로). 기록 옆 `.lock` 배타 잠금
/// 안에서 덧붙인다(Windows 의 `O_APPEND` 는 프로세스 사이 원자가 아니다). 잠금을 쥔 채 다른 잠금을 잡지 않는다.
pub fn append_record(home: &Home, row: &JValue) -> Result<(), CopyError> {
    if let Err(problem) = check_row(row, 0)? {
        return Err(CopyError::delegate(problem));
    }
    let root = pm_home_root(home);
    let (local_dir, _local_fd) = secure_machine_dir(&root, &LOCAL_DIR_PARTS, RECORD_DIR_LABEL)?;
    let path = local_dir.join(record_path(Path::new("")).file_name().unwrap_or_default());
    let shown = display(&path);
    let append_failed = |detail: String| CopyError::delegate(format!("위임 라운드 기록 append 실패: {shown}: {detail}"));
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(CopyError::delegate(format!("위임 라운드 기록이 regular file 이 아님: {shown}")));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(append_failed(FsError::io(error, &path).to_string())),
    }
    let payload = dumps(&sorted_row(row), JsonLayout::Compact) + "\n";
    let appended = with_record_lock(&path, || {
        Ok(append_atomic_mode(&path, &payload, RECORD_FILE_MODE).map_err(|error| error.to_string()))
    });
    match appended {
        Ok(Ok(())) => Ok(()),
        Ok(Err(detail)) => Err(append_failed(detail)),
        Err(PmError::Engine(error)) => Err(append_failed(error.detail)),
        Err(error) => Err(error.into()),
    }
}

/// `_delegate_round_record(home, copy_path)` — 이 사본의 마지막 기록 행(실경로가 같은 행). 없으면 거절(신뢰 뿌리는 PM 홈 기록이다).
pub fn delegate_round_record(ctx: &Ctx, copy_path: &Path) -> Result<JValue, CopyError> {
    let resolved = display(&resolve_from(ctx.cwd, copy_path)?);
    let mut found = None;
    for row in records(&pm_home_root(&ctx.home), ctx.out).map_err(records_error)? {
        if display(&resolve_lenient(Path::new(row_text(&row, "copy")))?) == resolved {
            found = Some(row);
        }
    }
    found.ok_or_else(|| CopyError::delegate(format!("위임 라운드 기록에 준비 기록 없음: {resolved} — 준비하지 않은 파일은 돌려받지 않습니다")))
}

pub(crate) fn records_error(error: crate::delegate_records::DelegateRecordsError) -> CopyError {
    match error {
        crate::delegate_records::DelegateRecordsError::Delegate(error) => CopyError::Delegate(error),
        crate::delegate_records::DelegateRecordsError::Engine(error) => error.into(),
    }
}

// ── 폴더 사슬과 배타 쓰기 ────────────────────────────────────────────────

/// 사슬 끝 폴더의 기술자(Unix). Windows 는 경로 기준이라 없다.
#[cfg(unix)]
pub type DirHandle = Option<std::os::fd::OwnedFd>;
#[cfg(not(unix))]
pub type DirHandle = Option<()>;

fn reject_part(part: &str, label: &str) -> Result<(), CopyError> {
    if part.is_empty() || part == "." || part == ".." || part.contains('/') || part.contains('\\') {
        return Err(CopyError::delegate(format!("{label} 경로 성분 거부: {}", py_repr_str(part))));
    }
    Ok(())
}

/// `_secure_machine_dir(root, parts, label=)` — `root`(링크를 푼 값) 아래 폴더를 링크를 따라가지 않는 사슬로 만들고(0700) 끝
/// 폴더 경로와 기술자를 돌려준다. 끝에 실경로가 `root` 의 엄격한 하위인지 본다.
#[cfg(unix)]
pub fn secure_machine_dir<S: AsRef<str>>(root: &Path, parts: &[S], label: &str) -> Result<(PathBuf, DirHandle), CopyError> {
    use crate::unix_sys::{mkdir_at, open_dir_at, open_dir_nofollow};
    use std::ffi::OsStr;
    let root = resolve_lenient(root)?;
    let mut current = root.clone();
    let mut handle = open_dir_nofollow(&root)
        .map_err(|error| CopyError::delegate(format!("slot cwd를 안전하게 열 수 없음: {}: {}", display(&root), FsError::io(error, &root))))?;
    for part in parts {
        let part = part.as_ref();
        reject_part(part, label)?;
        match mkdir_at(&handle, OsStr::new(part), COPY_DIR_MODE) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(FsError::io(error, Path::new(part)).into()),
        }
        let next = current.join(part);
        handle = open_dir_at(&handle, OsStr::new(part)).map_err(|error| {
            CopyError::delegate(format!("{label} 경로 symlink/비-directory 거부: {}: {}", display(&next), FsError::io(error, Path::new(part))))
        })?;
        current = next;
    }
    crate::harness::delegate_temp::assert_attempt_child_path(&root, &current, label)?;
    Ok((current, Some(handle)))
}

/// Windows — 경로 기준: 만들고, 링크(정션 포함)·폴더 아님을 거절하고, 실경로의 부모가 바로 위 폴더인지 본다(D11).
#[cfg(not(unix))]
pub fn secure_machine_dir<S: AsRef<str>>(root: &Path, parts: &[S], label: &str) -> Result<(PathBuf, DirHandle), CopyError> {
    let root = resolve_lenient(root)?;
    let mut current = root.clone();
    for part in parts {
        let part = part.as_ref();
        reject_part(part, label)?;
        let candidate = current.join(part);
        match std::fs::create_dir(&candidate) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(FsError::io(error, &candidate).into()),
        }
        let metadata = std::fs::symlink_metadata(&candidate)
            .map_err(|error| CopyError::delegate(format!("{label} 검사 실패: {}: {}", display(&candidate), FsError::io(error, &candidate))))?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(CopyError::delegate(format!("{label} symlink/비-directory 거부: {}", display(&candidate))));
        }
        if resolve_lenient(&candidate)?.parent() != Some(resolve_lenient(&current)?.as_path()) {
            return Err(CopyError::delegate(format!("{label} escape/교체 거부: {}", display(&candidate))));
        }
        current = candidate;
    }
    crate::harness::delegate_temp::assert_attempt_child_path(&root, &current, label)?;
    Ok((current, None))
}

/// `_write_exclusive_file(path, data, mode, parent_fd=)` — 링크를 따라가지 않는 배타 생성으로 바이트를 쓰고 sync 한다. 실패는
/// 부르는 쪽이 자기 글로 감싸는 OS 오류다(열기 실패는 이름을 싣는다).
pub fn write_exclusive_file(dir: &Path, handle: &DirHandle, name: &str, data: &[u8], mode: u32) -> Result<(), FsError> {
    use std::io::Write;
    let mut file = open_exclusive(dir, handle, name, mode)?;
    let unnamed = |error| FsError::Io { error, path: None, path2: None };
    file.write_all(data).map_err(unnamed)?;
    file.sync_all().map_err(unnamed)?;
    drop(file);
    readonly_attribute(&dir.join(name), mode)
}

#[cfg(unix)]
fn open_exclusive(_dir: &Path, handle: &DirHandle, name: &str, mode: u32) -> Result<std::fs::File, FsError> {
    let opened = match handle {
        Some(handle) => crate::unix_sys::create_new_file_at(handle, std::ffi::OsStr::new(name), mode),
        None => Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)),
    };
    opened.map_err(|error| FsError::io(error, Path::new(name)))
}

#[cfg(not(unix))]
fn open_exclusive(dir: &Path, _handle: &DirHandle, name: &str, _mode: u32) -> Result<std::fs::File, FsError> {
    let path = dir.join(name);
    std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|error| FsError::io(error, &path))
}

/// Unix 는 만들 때 권한을 받았다. Windows 는 쓰기 비트 없는 권한(0400)이면 쓴 뒤 읽기 전용 속성을 건다.
#[cfg(unix)]
fn readonly_attribute(_path: &Path, _mode: u32) -> Result<(), FsError> {
    Ok(())
}

#[cfg(not(unix))]
fn readonly_attribute(path: &Path, mode: u32) -> Result<(), FsError> {
    const OWNER_WRITE: u32 = 0o200;
    if mode & OWNER_WRITE != 0 {
        return Ok(());
    }
    let mut permissions = std::fs::metadata(path).map_err(|error| FsError::io(error, path))?.permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(path, permissions).map_err(|error| FsError::io(error, path))
}

// ── 사본 루트 ignore 규칙 ────────────────────────────────────────────────

fn check_ignore_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(.*):(\d+):(.*)$").expect("check-ignore 줄 정규식"))
}

/// `_parse_check_ignore_verbose_line(line)` — `소스:줄번호:패턴<TAB>경로` 를 (소스, 줄번호, 패턴) 으로. 경로는 마지막 탭에서 떼고,
/// 남은 글은 가장 오른쪽 `:숫자:` 에서 가른다(Windows 드라이브 콜론을 구분자로 오인하지 않는다).
pub fn parse_check_ignore_verbose_line(line: &str) -> Option<(String, String, String)> {
    let (prefix, _pathname) = line.rsplit_once('\t')?;
    let captures = check_ignore_line_re().captures(prefix)?;
    Some((captures[1].to_string(), captures[2].to_string(), captures[3].to_string()))
}

/// 실경로 포함 관계(Windows 는 마디마다 소문자 비교, 공통 규칙).
fn is_relative_to(child: &Path, root: &Path) -> bool {
    let fold = |component: Component<'_>| {
        let text = component.as_os_str().to_string_lossy().into_owned();
        if cfg!(windows) { text.to_lowercase() } else { text }
    };
    let root: Vec<String> = root.components().map(fold).collect();
    let child: Vec<String> = child.components().map(fold).collect();
    child.len() >= root.len() && child[..root.len()] == root[..]
}

/// `_ignore_source_definitely_untracked(cwd, source)` — 저장소 밖 출처와 `.git/` 안 출처는 추적될 수 없다.
fn ignore_source_definitely_untracked(cwd: &Path, source: &str) -> Result<bool, CopyError> {
    let resolved_source = resolve_lenient(&cwd.join(source))?;
    if !is_relative_to(&resolved_source, &resolve_lenient(cwd)?) {
        return Ok(true);
    }
    Ok(Path::new(source).components().next().is_some_and(|first| first.as_os_str() == ".git"))
}

/// git 출력의 실패 원인(표준 오류, 없으면 표준 출력, 둘 다 없으면 "원인 미상").
pub(crate) fn failure_cause(output: &crate::git::GitOutput) -> String {
    let stderr = py_strip(&output.stderr);
    let stdout = py_strip(&output.stdout);
    if !stderr.is_empty() {
        stderr.to_string()
    } else if !stdout.is_empty() {
        stdout.to_string()
    } else {
        "원인 미상".to_string()
    }
}

/// `_check_ignore_source_is_tracked(cwd, source)` — rc 0 추적, rc 1 추적 안 됨, 그 밖은 거절.
fn check_ignore_source_is_tracked(git: &dyn GitRunner, cwd: &Path, source: &str) -> Result<bool, CopyError> {
    if ignore_source_definitely_untracked(cwd, source)? {
        return Ok(false);
    }
    let output = git.run(cwd, &["ls-files", "--error-unmatch", "--", source], &[], None)?;
    match output.code {
        0 => Ok(true),
        1 => Ok(false),
        code => Err(CopyError::delegate(format!("git ls-files 실패(rc={code}): {}", failure_cause(&output)))),
    }
}

/// `_pool_bare_for_code_root(cwd)` — 두-git 풀 슬롯이면 그 풀의 공용 bare, 임베드·단일 clone 이면 None.
fn pool_bare_for_code_root(git: &dyn GitRunner, cwd: &Path) -> Result<Option<PathBuf>, CopyError> {
    let common = PathBuf::from(py_strip(&cluster_git(git, cwd, &["rev-parse", "--git-common-dir"])?));
    let common = resolve_lenient(&if common.is_absolute() { common } else { cwd.join(common) })?;
    let pm_home = resolve_lenient(&owning_pm_home(cwd)?)?;
    if common == resolve_lenient(&pm_home.join(".git"))? {
        return Ok(None);
    }
    Ok(Some(common))
}

/// `_check_ignore_observation` — 진단 글 한 조각(판정 입력이 아니다).
fn check_ignore_observation(code: i32, stdout: &str) -> String {
    if code == 1 {
        return "현재 이 경로를 무시하는 규칙이 없다".to_string();
    }
    match single_parsed_line(stdout) {
        Some((source, linenum, pattern)) => format!("현재 check-ignore 출처={source}:{linenum} 패턴={}", py_repr_str(&pattern)),
        None => format!("현재 check-ignore 출력={}", py_repr_str(stdout)),
    }
}

fn single_parsed_line(stdout: &str) -> Option<(String, String, String)> {
    let lines: Vec<&str> = py_splitlines(stdout, false).into_iter().filter(|line| !line.is_empty()).collect();
    match lines.as_slice() {
        [line] => parse_check_ignore_verbose_line(line),
        _ => None,
    }
}

/// Python `Path.stem`.
fn stem(path: &Path) -> String {
    path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `_assert_pool_bare_ignore_rule(bare, ignored=, observation=)` — 사본 루트가 실제로 무시되고 그 규칙이 이 풀 bare 의
/// `info/exclude` 에 있는가(둘 다). 파일 없음은 규칙 없음과 같은 거절, 읽기 실패는 엔진 오류다.
fn assert_pool_bare_ignore_rule(bare: &Path, ignored: bool, observation: &str) -> Result<(), CopyError> {
    let exclude = bare.join("info").join("exclude");
    let (shown, name) = (display(&exclude), stem(bare));
    if !ignored {
        return Err(CopyError::delegate(format!(
            "사본 루트가 이 슬롯에서 실제로 무시되지 않음 — {observation} · 정본은 {shown} 의 `{TICKET_COPY_POOL_IGNORE_RULE}` 줄이고 `pm-config repo add {name}` 1회로 엔진이 멱등 설치한다 · 그 줄이 이미 있으면 슬롯 안 `.gitignore` 의 부정 규칙이 정본보다 우선해 뒤집은 것이니 그 줄을 지워라"
        )));
    }
    let lines = if is_file(&exclude)? { py_splitlines(&read_text_lossy(&exclude)?, false).into_iter().map(str::to_string).collect() } else { Vec::new() };
    if lines.iter().any(|line| py_strip(line) == TICKET_COPY_POOL_IGNORE_RULE) {
        return Ok(());
    }
    Err(CopyError::delegate(format!(
        "사본 루트를 숨기는 ignore 규칙이 이 풀의 bare 에 없음 — 정본은 {shown} 의 `{TICKET_COPY_POOL_IGNORE_RULE}` 줄이다({observation}) · 이 bare 를 공유하는 모든 슬롯이 그 규칙을 함께 받는다 · `pm-config repo add {name}` 1회로 엔진이 멱등 설치한다"
    )))
}

/// `_assert_ticket_copy_root_ignored(cwd, cluster=, run_id=, ticket=)` — 사본 경로가 git 에서 실제로 무시되는지, 임베드 구성이면
/// 그 규칙이 추적되는 `.project_manager/.gitignore` 유래인지 본다. 정본은 구성마다 하나이고 다른 후보로 다시 시도하지 않는다.
pub fn assert_ticket_copy_root_ignored(git: &dyn GitRunner, cwd: &Path, cluster: &str, run_id: &str, ticket: &str) -> Result<(), CopyError> {
    let relative = as_posix(&crate::delegate_records::ticket_run_relative_dir(cluster, run_id, ticket).join(TICKET_COPY_SPEC_NAME));
    let output = git.run(cwd, &["check-ignore", "-v", &relative], &[], None)?;
    if output.code != 0 && output.code != 1 {
        return Err(CopyError::delegate(format!("git check-ignore 실패(rc={}): {}", output.code, failure_cause(&output))));
    }
    if let Some(bare) = pool_bare_for_code_root(git, cwd)? {
        return assert_pool_bare_ignore_rule(&bare, output.code == 0, &check_ignore_observation(output.code, &output.stdout));
    }
    if output.code == 1 {
        return Err(CopyError::delegate("사본 루트가 git 무시 대상이 아님 — `.project_manager/.gitignore` 의 `.local/` 규칙을 복원하라"));
    }
    let Some((source, linenum, pattern)) = single_parsed_line(&output.stdout) else {
        return Err(CopyError::delegate(format!(
            "git check-ignore -v 출력을 해석하지 못함(source:linenum:pattern 형식 아님): {}",
            py_repr_str(&output.stdout)
        )));
    };
    let expected = resolve_lenient(&cwd.join(TICKET_COPY_IGNORE_TRACKED_SOURCE))?;
    let observed = resolve_lenient(&cwd.join(&source))?;
    let pattern_shown = py_repr_str(&pattern);
    if observed != expected {
        let reason = if check_ignore_source_is_tracked(git, cwd, &source)? {
            "tracked 비정본 위치 유래 — 다른 클론에도 있지만 정본 위치가 아님"
        } else {
            "로컬 전용 소스 유래 — 다른 클론·채택자 트리에는 이 규칙이 없음"
        };
        return Err(CopyError::delegate(format!(
            "사본 루트를 숨기는 ignore 규칙이 정본 위치(`.project_manager/.gitignore`) 밖 출처 — {reason} — 출처={source}:{linenum} 패턴={pattern_shown} · `.project_manager/.gitignore` 에 `.local/` 규칙을 복원하라"
        )));
    }
    if !check_ignore_source_is_tracked(git, cwd, TICKET_COPY_IGNORE_TRACKED_SOURCE)? {
        return Err(CopyError::delegate(format!(
            "사본 루트를 숨기는 `.project_manager/.gitignore` 규칙이 untracked 상태 — 출처={source}:{linenum} 패턴={pattern_shown} · 이 클론에만 있는 파일이라 다른 클론·채택자 트리에는 없어 사본이 노출됩니다 — `.project_manager/.gitignore` 를 git add 로 커밋 이력에 넣어라"
        )));
    }
    Ok(())
}

// ── 예약 뒤 실패의 남은 라운드 ───────────────────────────────────────────

/// 예약 뒤 사본 깔기·기록 덧붙이기 실패의 진단 꼬리(D6). 기록 행이 없어 놓기로 닫을 수 없고, 고정 수열에서 남은 빈 양식 라운드가
/// 그 단계를 차지한다.
pub fn reserved_round_residue_unrecorded(board_rel: &str, ordinal: u64, role: &str) -> String {
    format!(
        " · 예약한 board 라운드는 남습니다: {board_rel}(순번 {ordinal}) — 산출 없는 빈 양식으로 남아 이 티켓의 {role} 단계를 차지합니다 — 기록 행이 없어 놓기로 닫을 수 없으니 board 의 그 파일(추적 안 됨)을 지운 뒤 다시 준비하세요"
    )
}

/// `_reserved_round_residue(board_rel, ordinal)` — 기록 행이 있는 예약(준비 뒤 board 동기 실패)의 진단 꼬리(Python 글 그대로).
pub fn reserved_round_residue(board_rel: &str, ordinal: u64) -> String {
    format!(" · 예약한 board 라운드는 남습니다: {board_rel}(순번 {ordinal}) — 산출 없음으로 남고 다음 준비는 다음 순번을 씁니다")
}

// ── 경로 대조와 읽기 ────────────────────────────────────────────────────

/// `_expected_slot_round_path(cwd, row)` — 기록 행이 인가하는 하나뿐인 슬롯 경로(어휘 조립, 해소 없음).
pub fn expected_slot_round_path(cwd: &Path, row: &JValue) -> Result<PathBuf, CopyError> {
    let name = round_filename(required_ordinal(row)?, row_text(row, "role")).map_err(|error| EngineError::new("RoundsError", error.0))?;
    Ok(cwd.join(row_ticket_relative_dir(row)).join(name))
}

/// `_same_lexical_path(left, right)` — 두 절대 경로가 글자 정리(`os.path.normpath`) 뒤 같은가.
pub fn same_lexical_path(left: &Path, right: &Path) -> bool {
    crate::paths::normalize_absolute(left) == crate::paths::normalize_absolute(right)
}

/// `_prune_empty_run_dir(ticket_dir)` — 티켓 자리를 닫은 뒤 빈 run-dir 을 걷는다. 비어 있지 않음·없음만 정상이고 그 밖의 OS
/// 오류는 엔진 오류다(D8).
pub fn prune_empty_run_dir(ticket_dir: &Path) -> Result<(), CopyError> {
    let Some(parent) = ticket_dir.parent() else { return Ok(()) };
    let name = parent.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    if name.is_empty() || name == TICKET_COPY_REL_ROOT[TICKET_COPY_REL_ROOT.len() - 1] {
        return Ok(());
    }
    match std::fs::remove_dir(parent) {
        Ok(()) => Ok(()),
        Err(error) if matches!(error.kind(), std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::NotFound) => Ok(()),
        Err(error) => Err(FsError::io(error, parent).into()),
    }
}

/// `_read_slot_round_text(copy_path)` — 링크를 따라가지 않고 정규 파일만 UTF-8 로 읽는다.
pub fn read_slot_round_text(copy_path: &Path) -> Result<String, CopyError> {
    use std::io::Read;
    let shown = display(copy_path);
    let read_failed = |error: FsError| CopyError::delegate(format!("티켓 라운드 사본 읽기 실패: {shown}: {error}"));
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, crate::unix_sys::O_NOFOLLOW);
    let mut file = options.open(copy_path).map_err(|error| read_failed(FsError::io(error, copy_path)))?;
    let metadata = file.metadata().map_err(|error| read_failed(FsError::Io { error, path: None, path2: None }))?;
    if !metadata.is_file() {
        return Err(CopyError::delegate(format!("티켓 라운드 사본이 정규 파일이 아님: {shown}")));
    }
    let mut raw = Vec::new();
    file.read_to_end(&mut raw).map_err(|error| read_failed(FsError::Io { error, path: None, path2: None }))?;
    match String::from_utf8(raw) {
        Ok(text) => Ok(text),
        Err(error) => {
            let message = utf8_error_message(error.as_bytes(), &error.utf8_error());
            Err(CopyError::delegate(format!("티켓 라운드 사본 UTF-8 손상: {shown}: {message}")))
        }
    }
}

/// `_assert_slot_run_dir_chain_is_plain(cwd, relative_dir)` — 티켓 자리까지의 모든 마디가 실폴더인가(링크 교체 거절).
pub fn assert_slot_run_dir_chain_is_plain(cwd: &Path, relative_dir: &Path) -> Result<(), CopyError> {
    let mut current = cwd.to_path_buf();
    for part in relative_dir.components() {
        current.push(part.as_os_str());
        let metadata = std::fs::symlink_metadata(&current).map_err(|error| {
            CopyError::delegate(format!("티켓 라운드 사본 경로 검사 실패: {}: {}", display(&current), FsError::io(error, &current)))
        })?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(CopyError::delegate(format!("티켓 라운드 사본 경로 symlink/비-directory 거부: {}", display(&current))));
        }
    }
    Ok(())
}

/// `_board_relative_path(home, board_path)` — 기록에 싣는 board 상대 경로(`/` 꼴). PM 홈 밖으로 해소되면 거절.
pub fn board_relative_path(home: &Home, board_path: &Path) -> Result<String, CopyError> {
    let root = pm_home_root(home);
    let resolved = resolve_lenient(board_path)?;
    match resolved.strip_prefix(&root) {
        Ok(relative) => Ok(as_posix(relative)),
        Err(_) => Err(CopyError::delegate(format!(
            "board 라운드 경로가 PM 홈 밖으로 해소됨: board={} · pm_home_root={}",
            display(board_path),
            display(&root)
        ))),
    }
}

/// `_read_board_round_text(board_path)` — 줄 끝 그대로 읽는다. 실패는 거절 글.
pub fn read_board_round_text(board_path: &Path) -> Result<String, CopyError> {
    read_text_keep_newlines(board_path)
        .map_err(|error| CopyError::delegate(format!("board 라운드 파일 읽기 실패: {}: {error}", display(board_path))))
}

/// `_reopen_round_path` 의 오류 옮김 — `RoundsError` 는 `"<티켓>: <글>"` 의 위임 거절이다.
pub fn reopen_refusal(ticket: &str, error: &pm_core::round_rules::RoundsError) -> CopyError {
    CopyError::delegate(format!("{ticket}: {}", error.0))
}

// ── 묶음 run 행 ─────────────────────────────────────────────────────────

/// `_cluster_run_rows(home, run_dir)` — run-dir 의 `(묶음, run_id)` 가 같은 행의 사본별 마지막 행 가운데 돌려받지도 놓지도 않은
/// 것과, 돌려받았지만 티켓 자리가 남은 것(앞선 돌려받기의 남은 정리, D5). 티켓·순번 차례. 없으면 거절.
pub fn cluster_run_rows(ctx: &Ctx, run_dir: &Path) -> Result<Vec<JValue>, CopyError> {
    let run_dir = resolve_from(ctx.cwd, run_dir)?;
    let run_id = run_dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let cluster = run_dir.parent().and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let mut latest: Vec<(String, JValue)> = Vec::new();
    for row in records(&pm_home_root(&ctx.home), ctx.out).map_err(records_error)? {
        if row_text(&row, "run_id") != run_id || py_strip(row_text(&row, "cluster")) != cluster {
            continue;
        }
        let copy = row_text(&row, "copy").to_string();
        match latest.iter_mut().find(|(key, _)| *key == copy) {
            Some((_, slot)) => *slot = row,
            None => latest.push((copy, row)),
        }
    }
    let mut rows = Vec::new();
    for (copy, row) in latest {
        if row.get("abandoned_at").is_some() {
            continue;
        }
        let uncollected = row.get("collected_at") == Some(&JValue::Null);
        let leftover = !uncollected && Path::new(&copy).parent().map(lexists).transpose()?.unwrap_or(false);
        if uncollected || leftover {
            rows.push(row);
        }
    }
    if rows.is_empty() {
        return Err(CopyError::delegate(format!(
            "위임 라운드 기록에 이 run 의 돌려받지 않은 준비가 없습니다: {} — 준비하지 않았거나 이미 처분된 run 입니다",
            display(&run_dir)
        )));
    }
    let mut keyed = Vec::with_capacity(rows.len());
    for row in rows {
        keyed.push((row_text(&row, "ticket").to_string(), required_ordinal(&row)?, row));
    }
    keyed.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    Ok(keyed.into_iter().map(|(_, _, row)| row).collect())
}

// ── 놓기의 생존 판정 ────────────────────────────────────────────────────

/// `_abandon_raw_record_hint(home, row)` — 거절 글에 붙이는 참고(판정 입력이 아니다). 같은 (티켓, 역할) 의 마감하지 않은 raw
/// 기록 행. raw 기록을 읽지 못하면 엔진 오류다(D4). 거절 글을 만들 때만 부른다.
fn abandon_raw_record_hint(home: &Home, row: &JValue) -> Result<String, CopyError> {
    let (_raw_dir, path) = raw_storage_paths(&pm_home_root(home), "delegate", None)?;
    let rows = raw_records(&path, true, false).map_err(EngineError::from)?;
    let Some(latest) = rows.iter().find(|item| item.get("ticket") == row.get("ticket") && item.get("role") == row.get("role")) else {
        return Ok(String::new());
    };
    let pid = latest.get("pid");
    let liveness = if pid_is_alive(pid)? { "생존" } else { "사망" };
    Ok(format!(
        " · 참고(판정 입력 아님): 같은 티켓·역할의 미마감 raw 레코드가 있습니다 — id={} pid={}({liveness})",
        py_str(latest.get("id")),
        py_str(pid)
    ))
}

/// `_abandon_liveness_problem(home, row, copy_path=)` — 종료 증거 판정(거절 글 또는 None). `owner_pid` 가 없으면 증거가 없어
/// 거절, 살아 있으면 거절.
pub fn abandon_liveness_problem(home: &Home, row: &JValue, copy_path: &Path) -> Result<Option<String>, CopyError> {
    let coordinates = format!(
        "ticket={} · role={} · ordinal={} · prepared_at={} · copy={}",
        row_text(row, "ticket"),
        row_text(row, "role"),
        py_str(row.get("ordinal")),
        row_text(row, "prepared_at"),
        display(copy_path)
    );
    let Some(owner_pid) = row.get("owner_pid") else {
        let hint = abandon_raw_record_hint(home, row)?;
        return Ok(Some(format!(
            "이 예약에는 종료 증거가 없습니다(위임 라운드 기록 행에 owner_pid 없음) — run 이 끝났음을 확인했다면 {ABANDON_ASSUME_DEAD_FLAG} 로 다시 부르세요: {coordinates}{hint}"
        )));
    };
    if pid_is_alive(Some(owner_pid))? {
        let hint = abandon_raw_record_hint(home, row)?;
        let pid = py_str(Some(owner_pid));
        return Ok(Some(format!(
            "준비를 소유한 프로세스가 실행 중이라 포기하지 않습니다 — pid={pid} (`ps -p {pid}` 로 확인) · 의도한 우회는 {ABANDON_ASSUME_DEAD_FLAG}: {coordinates}{hint}"
        )));
    }
    Ok(None)
}

/// `_is_valid_discard_reason(row.get("discard_reason"))`.
pub fn recorded_discard_reason(row: &JValue) -> bool {
    row.get("discard_reason").is_some_and(valid_discard_reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    /// check-ignore 줄은 마지막 탭에서 경로를 떼고 가장 오른쪽 `:숫자:` 에서 가른다(Python `test_pm_delegate_rounds.py` 의
    /// 해석 규칙과 같은 사례).
    #[test]
    fn check_ignore_line_splits_at_last_tab_and_rightmost_number() {
        assert_eq!(
            parse_check_ignore_verbose_line(".project_manager/.gitignore:3:.local/\t.project_manager/.local/x/spec.md"),
            Some((".project_manager/.gitignore".into(), "3".into(), ".local/".into()))
        );
        // 패턴에 탭이 있어도 경로만 떼어 낸다(첫 탭에서 자르면 패턴이 잘린다).
        assert_eq!(parse_check_ignore_verbose_line("src:1:a\tb\tpath"), Some(("src".into(), "1".into(), "a\tb".into())));
        // Windows 출처의 드라이브 콜론은 구분자가 아니다.
        assert_eq!(parse_check_ignore_verbose_line("C:\\x\\exclude:12:/p/\tpath"), Some((r"C:\x\exclude".into(), "12".into(), "/p/".into())));
        assert_eq!(parse_check_ignore_verbose_line("no-tab"), None);
        assert_eq!(parse_check_ignore_verbose_line("src:x:p\tpath"), None);
    }

    /// 기록 행은 키 정렬·공백 없는 구분자로 쓰고 파일은 0600 이다. 기존 바이트는 그대로 두고 덧붙인다.
    #[test]
    fn record_append_writes_sorted_compact_rows_owner_only() {
        let d = TempDir::new();
        let root = resolve_lenient(d.path()).unwrap();
        let home = crate::paths::home_at(&root, None, None).unwrap();
        let copy = if cfg!(windows) { "C:/x/01-architect.md" } else { "/x/01-architect.md" };
        let row = pm_pycompat::pyjson::loads(&format!(
            r#"{{"ticket":"T-0001","role":"architect","ordinal":1,"run_id":"0123456789abcdef0123456789abcdef","cluster":"C-gen","copy":"{copy}","board_rel":"b/r.md","prepared_at":"t","collected_at":null}}"#
        ))
        .unwrap();
        append_record(&home, &row).unwrap();
        append_record(&home, &row).unwrap();
        let path = record_path(&root);
        let text = std::fs::read_to_string(&path).unwrap();
        let line = format!(
            r#"{{"board_rel":"b/r.md","cluster":"C-gen","collected_at":null,"copy":"{copy}","ordinal":1,"prepared_at":"t","role":"architect","run_id":"0123456789abcdef0123456789abcdef","ticket":"T-0001"}}"#
        );
        assert_eq!(text, format!("{line}\n{line}\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            let mut lock = path.as_os_str().to_os_string();
            lock.push(".lock");
            assert_eq!(std::fs::metadata(&lock).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // 형식이 틀린 행은 쓰지 않는다.
        let mut bad = row.clone();
        set_key(&mut bad, "ordinal", JValue::Int(0));
        assert!(append_record(&home, &bad).unwrap_err().refusal().unwrap().message().contains("값 형식 불일치"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{line}\n{line}\n"));
        // 기록 자리가 폴더면 정규 파일이 아니라는 거절이다.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(append_record(&home, &row).unwrap_err().to_string().starts_with("위임 라운드 기록이 regular file 이 아님: "));
    }

    /// 다른 스레드가 기록 잠금을 쥐고 있으면 덧붙이기가 기다린다(Python `test_rounds_record_append_holds_the_record_lock`).
    #[test]
    fn record_append_waits_for_the_record_lock() {
        let d = TempDir::new();
        let root = resolve_lenient(d.path()).unwrap();
        let home = crate::paths::home_at(&root, None, None).unwrap();
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        let mut lock = record_path(&root).as_os_str().to_os_string();
        lock.push(".lock");
        let lock = PathBuf::from(lock);
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = {
            let lock = lock.clone();
            std::thread::spawn(move || {
                exclusive_file_lock(&lock, RECORD_FILE_MODE, || {
                    held_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                })
                .unwrap();
            })
        };
        held_rx.recv().unwrap();
        let copy = if cfg!(windows) { "C:/x/01-architect.md" } else { "/x/01-architect.md" };
        let row = pm_pycompat::pyjson::loads(&format!(
            r#"{{"ticket":"T-0001","role":"architect","ordinal":1,"run_id":"0123456789abcdef0123456789abcdef","cluster":"C-T-0001","copy":"{copy}","board_rel":"b","prepared_at":"t","collected_at":null}}"#
        ))
        .unwrap();
        let writer = std::thread::spawn(move || append_record(&home, &row).map_err(|error| error.to_string()));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!record_path(&root).exists(), "잠금을 쥔 동안 덧붙이면 안 된다");
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        writer.join().unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(record_path(&root)).unwrap().lines().count(), 1);
    }

    /// 폴더 사슬은 링크 마디를 따라가지 않고, `""`·`.`·`..`·구분자가 든 마디를 거절한다.
    #[test]
    fn secure_chain_refuses_links_and_bad_parts() {
        let d = TempDir::new();
        let root = resolve_lenient(d.path()).unwrap();
        let (made, _handle) = secure_machine_dir(&root, &["a", "b"], RUN_DIR_LABEL).unwrap();
        assert_eq!(made, root.join("a").join("b"));
        for bad in ["", ".", "..", "x/y", "x\\y"] {
            let error = secure_machine_dir(&root, &["a", bad], RUN_DIR_LABEL).unwrap_err().to_string();
            assert_eq!(error, format!("{RUN_DIR_LABEL} 경로 성분 거부: {}", py_repr_str(bad)));
        }
        #[cfg(unix)]
        {
            let outside = root.join("outside");
            std::fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
            let error = secure_machine_dir(&root, &["link", "x"], RUN_DIR_LABEL).unwrap_err().to_string();
            assert!(error.starts_with(&format!("{RUN_DIR_LABEL} 경로 symlink/비-directory 거부: {}", display(&root.join("link")))), "{error}");
            assert!(!outside.join("x").exists());
        }
    }

    /// 배타 쓰기는 권한을 받고(사본 0600, 입력 0400) 이미 있는 이름을 덮지 않는다.
    #[test]
    fn exclusive_write_sets_mode_and_refuses_existing() {
        let d = TempDir::new();
        let root = resolve_lenient(d.path()).unwrap();
        let (dir, handle) = secure_machine_dir(&root, &["t"], RUN_DIR_LABEL).unwrap();
        write_exclusive_file(&dir, &handle, "spec.md", b"spec\n", COPY_INPUT_MODE).unwrap();
        write_exclusive_file(&dir, &handle, "01-architect.md", b"seed\n", COPY_FILE_MODE).unwrap();
        assert_eq!(std::fs::read(dir.join("spec.md")).unwrap(), b"spec\n");
        let error = write_exclusive_file(&dir, &handle, "spec.md", b"x", COPY_INPUT_MODE).unwrap_err();
        // Unix 는 폴더 핸들 기준 이름으로 열어 이름만, Windows 는 Python 처럼 온 경로로 열어 온 경로를 싣는다.
        let named = if cfg!(windows) { pm_pycompat::pyfmt::py_repr_str(&display(&dir.join("spec.md"))) } else { "'spec.md'".to_string() };
        assert!(error.to_string().contains(&named), "{error}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join("spec.md")).unwrap().permissions().mode() & 0o777, 0o400);
            assert_eq!(std::fs::metadata(dir.join("01-architect.md")).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700 & !0o022);
        }
        #[cfg(windows)]
        assert!(std::fs::metadata(dir.join("spec.md")).unwrap().permissions().readonly());
    }

    /// 경로 대조는 글자 정리만 한다(해소 없음). run-dir 경로는 역할 마디 없이 `<뿌리>/<묶음>/<run_id>/<티켓>` 이고 길이 예산 안이다
    /// (Python `test_run_dir_path_has_no_role_segment_and_fits_budget`).
    #[test]
    fn run_dir_path_has_no_role_segment_and_fits_budget() {
        let run_id = "0123456789abcdef0123456789abcdef";
        let relative = crate::delegate_records::ticket_run_relative_dir("C-gen", run_id, "T-0001");
        assert_eq!(as_posix(&relative), format!(".project_manager/.local/delegate-ticket-copies/C-gen/{run_id}/T-0001"));
        let file = as_posix(&relative.join("01-code-reviewer.md"));
        assert!(!file.contains("/code-reviewer/") && file.len() < 120, "{file}");
        let base = if cfg!(windows) { Path::new("C:\\w") } else { Path::new("/w") };
        assert!(same_lexical_path(&base.join("a/./b"), &base.join("a/b")));
        assert!(same_lexical_path(&base.join("a/x/../b"), &base.join("a/b")));
        assert!(!same_lexical_path(&base.join("a/b"), &base.join("a/c")));
    }

    /// 빈 run-dir 만 걷고, 사본 루트 자신과 비어 있지 않은 폴더는 남긴다.
    #[test]
    fn prune_removes_only_an_empty_run_dir() {
        let d = TempDir::new();
        let root = resolve_lenient(d.path()).unwrap().join("delegate-ticket-copies");
        let run_dir = root.join("C-gen").join("r1");
        std::fs::create_dir_all(run_dir.join("T-0002")).unwrap();
        prune_empty_run_dir(&run_dir.join("T-0001")).unwrap();
        assert!(run_dir.exists());
        std::fs::remove_dir(run_dir.join("T-0002")).unwrap();
        prune_empty_run_dir(&run_dir.join("T-0001")).unwrap();
        assert!(!run_dir.exists());
        prune_empty_run_dir(&run_dir.join("T-0001")).unwrap();
        prune_empty_run_dir(&root.join("T-0001")).unwrap();
        assert!(root.exists());
    }

    /// 빈 run-dir 걷기의 "비어 있지 않음·없음" 밖 OS 오류는 엔진 오류다(D8, Python 은 모든 OS 오류를 무시했다).
    #[cfg(unix)]
    #[test]
    fn prune_failure_other_than_not_empty_is_an_engine_error() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new();
        let cluster = resolve_lenient(d.path()).unwrap().join("delegate-ticket-copies").join("C-gen");
        let run_dir = cluster.join("r1");
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::set_permissions(&cluster, std::fs::Permissions::from_mode(0o500)).unwrap();
        let outcome = prune_empty_run_dir(&run_dir.join("T-0001"));
        std::fs::set_permissions(&cluster, std::fs::Permissions::from_mode(0o700)).unwrap();
        match outcome {
            Err(CopyError::Pm(PmError::Engine(error))) => assert_eq!(error.kind, "PermissionError"),
            other => panic!("엔진 오류가 아니다: {other:?}"),
        }
        assert!(run_dir.exists());
    }

    /// 사본 읽기는 링크·정규 파일 아님·UTF-8 아님을 거절한다.
    #[test]
    fn slot_round_read_refuses_links_non_files_and_bad_utf8() {
        let d = TempDir::new();
        let root = resolve_lenient(d.path()).unwrap();
        std::fs::write(root.join("ok.md"), "가\r\n").unwrap();
        assert_eq!(read_slot_round_text(&root.join("ok.md")).unwrap(), "가\r\n");
        std::fs::write(root.join("bad.md"), b"\xff").unwrap();
        assert!(read_slot_round_text(&root.join("bad.md")).unwrap_err().to_string().starts_with("티켓 라운드 사본 UTF-8 손상: "));
        let missing = read_slot_round_text(&root.join("none.md")).unwrap_err().to_string();
        assert!(missing.starts_with("티켓 라운드 사본 읽기 실패: "), "{missing}");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("ok.md"), root.join("link.md")).unwrap();
            assert!(read_slot_round_text(&root.join("link.md")).unwrap_err().to_string().starts_with("티켓 라운드 사본 읽기 실패: "));
        }
    }
}
