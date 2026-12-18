//! 파일 읽기·쓰기·잠금 (Python `infra/fs.py` 의 2단계 명령이 쓰는 부분).
//!
//! 읽기는 `std::fs::read` 로 연다. Windows 에서 std 의 기본 공유 모드는 FILE_SHARE_READ, FILE_SHARE_WRITE,
//! FILE_SHARE_DELETE 셋이라(`OpenOptionsExt::share_mode` 문서) 읽는 동안에도 원자 교체와 지우기가 된다.
//! 잠금은 std `File::lock`(Linux flock, Windows LockFileEx)이고 잠금을 못 잡으면 몸통을 돌리지 않는다.
//! Windows 원자 교체는 POSIX 의미 이름 바꾸기(`SetFileInformationByHandle`, 아래 `win` 모듈)다.

use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_pycompat::pyfmt::py_repr_str;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Python `DEFAULT_LOCK_MODE` — 잠금 파일을 새로 만들 때의 권한(umask 적용).
pub const DEFAULT_LOCK_MODE: u32 = 0o644;
/// Python `DEFAULT_APPEND_MODE` — 덧붙이기가 파일을 새로 만들 때의 권한(umask 적용).
pub const DEFAULT_APPEND_MODE: u32 = 0o644;
/// `board_lock` 의 잠금 파일 이름(`home.local_dir` 아래).
pub const BOARD_LOCK_NAME: &str = "board.lock";
/// 원자 쓰기의 임시 파일 꼬리(같은 폴더의 `파일이름.tmp`).
pub const TEMP_SUFFIX: &str = ".tmp";
/// 강제 지우기의 시도 횟수.
pub const FORCE_DELETE_RETRIES: u32 = 3;
/// 강제 지우기 시도 사이 대기(남이 잡은 짧은 핸들이 닫힐 시간).
pub const FORCE_DELETE_RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(50);

/// Win32 `ERROR_INVALID_PARAMETER` — POSIX 의미 이름 바꾸기를 모르는 환경.
const ERROR_INVALID_PARAMETER: i32 = 87;
/// Python `_atomic_replace_failure` 가 87 에 붙이는 글(앞 공백 포함).
const UNSUPPORTED_RENAME_TAIL: &str = " (POSIX 의미 rename 미지원 환경 — Windows 10 1709 미만 또는 그 의미를 모르는 파일시스템). `os.replace` 로 내려앉지 않는다: 그 수단은 열린 리더가 있으면 WinError 5 로 막혀 락-free 읽기 보장을 내지 못한다";

/// 파이썬 `UnicodeDecodeError` 문구 (`'utf-8' codec can't decode ...`).
pub fn utf8_error_message(bytes: &[u8], err: &std::str::Utf8Error) -> String {
    let pos = err.valid_up_to();
    let first = bytes[pos];
    match err.error_len() {
        None => {
            let end = bytes.len() - 1;
            if end == pos {
                format!("'utf-8' codec can't decode byte 0x{first:02x} in position {pos}: unexpected end of data")
            } else {
                format!("'utf-8' codec can't decode bytes in position {pos}-{end}: unexpected end of data")
            }
        }
        Some(len) if len > 1 => format!(
            "'utf-8' codec can't decode bytes in position {pos}-{}: invalid continuation byte",
            pos + len - 1
        ),
        Some(_) => {
            let reason = if (0x80..=0xc1).contains(&first) || first >= 0xf5 {
                "invalid start byte"
            } else {
                "invalid continuation byte"
            };
            format!("'utf-8' codec can't decode byte 0x{first:02x} in position {pos}: {reason}")
        }
    }
}

/// 파일 함수의 실패. 표시 글은 Python `str(exc)`, `type_name` 은 Python 예외 클래스 이름이다.
#[derive(Debug)]
pub enum FsError {
    /// OS 오류. 경로는 없음(write·sync), 하나(열기·읽기·지우기), 둘(Linux 교체) 가운데 하나다.
    Io { error: std::io::Error, path: Option<String>, path2: Option<String> },
    Decode(String),
    /// 잠금(`release` 거짓)이나 해제(참) 실패.
    Lock { release: bool, error: std::io::Error },
    /// Windows POSIX 의미 이름 바꾸기 실패(Win32 번호).
    Replace { src: String, dst: String, code: i32 },
    /// 덧붙이기의 짧은 쓰기(Rust 판만).
    ShortWrite { path: String, written: usize, expected: usize },
    /// 강제 지우기가 시도를 다 썼다. `tree` 는 트리 지우기(글의 "디렉토리"), `clear_failures` 는 권한 풀기 실패다.
    Cleanup { path: String, tree: bool, attempts: u32, last: Box<FsError>, clear_failures: Vec<FsError> },
    /// 원자 쓰기가 실패한 뒤 임시 파일 지우기도 실패했다. 표시는 원래 오류다.
    TempLeft { error: Box<FsError>, temp: String, cleanup: Box<FsError> },
}

impl FsError {
    pub fn io(error: std::io::Error, path: &Path) -> FsError {
        FsError::Io { error, path: Some(crate::paths::display(path)), path2: None }
    }

    fn io_without_path(error: std::io::Error) -> FsError {
        FsError::Io { error, path: None, path2: None }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            FsError::Io { error, .. } => io_type_name(error),
            FsError::Decode(_) => "UnicodeDecodeError",
            FsError::Lock { error, .. } => match Os::CURRENT {
                Os::Windows => "OSError",
                Os::Other => io_type_name(error),
            },
            FsError::Replace { .. } => "AtomicReplaceError",
            FsError::ShortWrite { .. } | FsError::Cleanup { .. } => "OSError",
            FsError::TempLeft { error, .. } => error.type_name(),
        }
    }
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FsError::Io { error, path, path2 } => {
                let text = os_error_text(error);
                match (error.raw_os_error(), path, path2) {
                    (Some(_), Some(path), Some(path2)) => {
                        write!(f, "{text}: {} -> {}", py_repr_str(path), py_repr_str(path2))
                    }
                    (Some(_), Some(path), None) => write!(f, "{text}: {}", py_repr_str(path)),
                    _ => f.write_str(&text),
                }
            }
            FsError::Decode(message) => f.write_str(message),
            FsError::Lock { release, error } => f.write_str(&lock_failure_text(Os::CURRENT, *release, error)),
            FsError::Replace { src, dst, code } => f.write_str(&replace_failure_text(src, dst, *code)),
            FsError::ShortWrite { path, written, expected } => {
                write!(f, "덧붙이기가 일부만 쓰였습니다: {path} ({written}/{expected} 바이트)")
            }
            FsError::Cleanup { path, tree, attempts, last, .. } => write!(
                f,
                "{} 정리 실패 — {attempts}회 시도 후에도 남아 있습니다: {path} ({}: {last})",
                if *tree { CLEANUP_TREE_WORD } else { CLEANUP_FILE_WORD },
                last.type_name()
            ),
            FsError::TempLeft { error, .. } => write!(f, "{error}"),
        }
    }
}

/// 처리하지 못한 파일 실패 — 예외 이름과 문구의 엔진 오류. 권한 풀기 실패와 남은 임시 파일은 원인 줄이다.
impl From<FsError> for EngineError {
    fn from(error: FsError) -> Self {
        let mut engine = EngineError::new(error.type_name(), error.to_string());
        match error {
            FsError::Cleanup { clear_failures, .. } => {
                for failure in clear_failures {
                    engine = engine.caused_by(format!("{}: {failure}", failure.type_name()));
                }
                engine
            }
            FsError::TempLeft { error, temp, cleanup } => {
                let mut inner = EngineError::from(*error);
                inner.causes.push(format!("임시 파일을 지우지 못했습니다: {temp} ({}: {cleanup})", cleanup.type_name()));
                inner
            }
            _ => engine,
        }
    }
}

/// Python 이 OS 오류 번호로 고르는 `OSError` 하위 클래스 이름.
pub(crate) fn io_type_name(error: &std::io::Error) -> &'static str {
    io_type_name_for(ErrorNumbering::CURRENT, error.kind(), error.raw_os_error())
}

/// OS 오류 번호의 틀. Windows 는 Win32 번호, Unix 는 errno 이고 errno 값은 Linux 와 그 밖의 Unix 가 일부 다르다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorNumbering {
    Windows,
    Linux,
    OtherUnix,
}

impl ErrorNumbering {
    pub const CURRENT: ErrorNumbering = if cfg!(windows) {
        ErrorNumbering::Windows
    } else if cfg!(target_os = "linux") {
        ErrorNumbering::Linux
    } else {
        ErrorNumbering::OtherUnix
    };
}

/// `io_type_name` 의 판정. Windows 는 Win32 번호가 있으면 번호 표, 없으면 오류 종류로 고른다. Unix 는 오류 종류(std 가
/// 그 OS 의 errno 상수로 정한다)로 고르고, std 가 종류를 주지 않는데 Python 이 이름을 두는 errno 만 번호로 고른다. Python 3.12
/// 실측 자료(`tests/fixtures/conf_cases.hex` 의 `os_error_*` 줄)와 Windows 0~65535, Linux 0~4095 전부가 같다.
pub fn io_type_name_for(numbering: ErrorNumbering, kind: std::io::ErrorKind, raw: Option<i32>) -> &'static str {
    match (numbering, raw) {
        (ErrorNumbering::Windows, Some(code)) => win32_error_name(code),
        (ErrorNumbering::Windows, None) => kind_name(kind).unwrap_or("OSError"),
        (unix, _) => kind_name(kind).unwrap_or_else(|| unix_errno_name(unix, raw)),
    }
}

/// Python 이 이름을 따로 두는 오류 종류.
fn kind_name(kind: std::io::ErrorKind) -> Option<&'static str> {
    use std::io::ErrorKind;
    Some(match kind {
        ErrorKind::NotFound => "FileNotFoundError",
        ErrorKind::PermissionDenied => "PermissionError",
        ErrorKind::AlreadyExists => "FileExistsError",
        ErrorKind::IsADirectory => "IsADirectoryError",
        ErrorKind::NotADirectory => "NotADirectoryError",
        ErrorKind::Interrupted => "InterruptedError",
        ErrorKind::WouldBlock => "BlockingIOError",
        ErrorKind::BrokenPipe => "BrokenPipeError",
        ErrorKind::ConnectionReset => "ConnectionResetError",
        ErrorKind::ConnectionAborted => "ConnectionAbortedError",
        ErrorKind::ConnectionRefused => "ConnectionRefusedError",
        ErrorKind::TimedOut => "TimeoutError",
        _ => return None,
    })
}

/// std 가 종류를 주지 않는데 Python 이 이름을 두는 errno. ESRCH·ECHILD 는 Unix 공통 번호, ESHUTDOWN·EALREADY·EINPROGRESS 는
/// Linux 번호다(다른 Unix 는 번호가 달라 `OSError`).
fn unix_errno_name(numbering: ErrorNumbering, raw: Option<i32>) -> &'static str {
    match (raw, numbering) {
        (Some(3), _) => "ProcessLookupError",
        (Some(10), _) => "ChildProcessError",
        (Some(108), ErrorNumbering::Linux) => "BrokenPipeError",
        (Some(114 | 115), ErrorNumbering::Linux) => "BlockingIOError",
        _ => "OSError",
    }
}

/// Python 3.12(Windows)의 `OSError(None, 글, None, Win32 번호)` 이름.
fn win32_error_name(code: i32) -> &'static str {
    match code {
        2 | 3 | 15 | 18 | 53 | 67 | 161 | 206 => "FileNotFoundError",
        5 | 16 | 19..=36 | 65 | 82 | 83 | 108 | 132 | 158 | 167 | 10013 => "PermissionError",
        80 | 183 => "FileExistsError",
        89 | 164 | 215 | 10035..=10037 => "BlockingIOError",
        109 | 232 | 10058 => "BrokenPipeError",
        128 | 129 => "ChildProcessError",
        267 => "NotADirectoryError",
        10004 => "InterruptedError",
        10053 => "ConnectionAbortedError",
        10054 => "ConnectionResetError",
        10060 => "TimeoutError",
        10061 => "ConnectionRefusedError",
        _ => "OSError",
    }
}

/// `[Errno N] 설명`(OS 번호가 있을 때) 또는 `설명` — std 표시 글에서 ` (os error N)` 을 뗀다.
/// Windows 의 OS 번호는 Win32 오류 번호라 Python 처럼 `[WinError N] 설명` 이고, 설명은 `win32_message` 규칙으로 끝을 정리한다.
pub(crate) fn os_error_text(error: &std::io::Error) -> String {
    let text = error.to_string();
    let description = text.split(" (os error").next().unwrap_or(&text);
    match (error.raw_os_error(), Os::CURRENT) {
        (Some(number), Os::Windows) => format!("[WinError {number}] {}", win32_message(description)),
        (Some(number), Os::Other) => format!("[Errno {number}] {description}"),
        (None, _) => description.to_string(),
    }
}

/// Windows 시스템 글(FormatMessageW)의 끝 정리 — CPython `PyErr_SetExcFromWindowsErr` 처럼 끝에서 공백 이하 글자(U+0020 이하)와
/// 마침표를 뗀다.
fn win32_message(description: &str) -> &str {
    description.trim_end_matches(|c: char| c <= ' ' || c == '.')
}

/// 잠금·해제 실패 글. Windows 는 Python 판의 LockFileEx·UnlockFileEx 글, 그 밖은 fcntl 꼴(경로 없음).
fn lock_failure_text(os: Os, release: bool, error: &std::io::Error) -> String {
    match os {
        Os::Windows => {
            let (step, call) = if release { ("해제", "UnlockFileEx") } else { ("획득", "LockFileEx") };
            match error.raw_os_error() {
                Some(code) => format!("Windows 배타 파일락 {step} 실패 — {call} WinError {code}"),
                None => format!("Windows 배타 파일락 {step} 실패 — {call} {error}"),
            }
        }
        Os::Other => os_error_text(error),
    }
}

/// Python `_atomic_replace_failure` 의 `str(exc)`.
fn replace_failure_text(src: &str, dst: &str, code: i32) -> String {
    let mut text =
        format!("[WinError {code}] 원자 교체 실패 — SetFileInformationByHandle(FileRenameInfoEx) WinError {code}: {src} → {dst}");
    if code == ERROR_INVALID_PARAMETER {
        text.push_str(UNSUPPORTED_RENAME_TAIL);
    }
    text
}

/// 몸통 실패의 한 줄 글(해제 실패의 원인 줄).
fn body_failure_line(error: &PmError) -> String {
    match error {
        PmError::Reject(message) => message.clone(),
        PmError::Engine(engine) => format!("{}: {}", engine.kind, engine.detail),
    }
}

// ── 존재 확인 ────────────────────────────────────────────────────────────

/// Windows `ERROR_INVALID_NAME` — 경로에 파일 이름으로 쓸 수 없는 글자(`:` `|` `"` `<` `>` 등)가 들었다.
const WINDOWS_ERROR_INVALID_NAME: i32 = 123;

/// 존재 확인에서 "없음" 으로 보는 OS 오류 — 없는 경로와 중간이 폴더가 아닌 경로, 그리고 Windows 에서 이름으로 쓸 수 없는 글자가
/// 든 경로다(그런 이름의 파일은 있을 수 없다. Python `Path.exists` 도 거짓이다). 셸 명령의 낱말을 경로로 읽는 가드가
/// `{recursive:` 같은 낱말에서 엔진 오류로 끝나지 않게 한다.
pub fn is_absent(error: &std::io::Error) -> bool {
    matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
        || (cfg!(windows) && error.raw_os_error() == Some(WINDOWS_ERROR_INVALID_NAME))
}

/// `path` 가 있고 `kind` 를 만족하는가(심볼릭 링크는 따라간다). 없음·중간이 폴더 아님만 거짓이고 그 밖의 OS 오류는
/// `FsError::Io` 다. Python 3.12 `Path.is_dir`·`is_file` 보다 좁다: 그쪽은 `EBADF`·`ELOOP` 와 Windows 오류 21·1921
/// 도 거짓으로 보지만, 여기서는 처리하지 못하는 실패를 없음으로 바꾸지 않는다(Windows 오류 123 은 [`is_absent`] 가 없음으로 본다).
fn is_kind(path: &Path, kind: fn(&std::fs::Metadata) -> bool) -> Result<bool, FsError> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(kind(&metadata)),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path)),
    }
}

/// 폴더 항목 이름(읽기 순서, 이름은 표시용으로 손실 변환). 없으면 빈 목록, 그 밖의 읽기 실패는 `FsError::Io`.
pub fn listed_names(dir: &Path) -> Result<Vec<String>, FsError> {
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(error) if is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(FsError::io(error, dir)),
    };
    let mut names = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|error| FsError::io(error, dir))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

/// 엄격한 `Path.is_dir()`.
pub fn is_dir(path: &Path) -> Result<bool, FsError> {
    is_kind(path, std::fs::Metadata::is_dir)
}

/// 엄격한 `Path.is_file()`.
pub fn is_file(path: &Path) -> Result<bool, FsError> {
    is_kind(path, std::fs::Metadata::is_file)
}

// ── 읽기 ────────────────────────────────────────────────────────────────

/// `read_bytes_shared(path)`.
pub fn read_bytes(path: &Path) -> Result<Vec<u8>, FsError> {
    std::fs::read(path).map_err(|e| FsError::io(e, path))
}

/// `read_text_shared(path, encoding="utf-8", newline="")` — 개행 번역 없이.
pub fn read_text_keep_newlines(path: &Path) -> Result<String, FsError> {
    let bytes = read_bytes(path)?;
    match std::str::from_utf8(&bytes) {
        Ok(_) => Ok(String::from_utf8(bytes).expect("검증됨")),
        Err(e) => Err(FsError::Decode(utf8_error_message(&bytes, &e))),
    }
}

/// `read_text_shared(path, encoding="utf-8")` — 범용 개행(`\r\n`·`\r` → `\n`).
pub fn read_text(path: &Path) -> Result<String, FsError> {
    Ok(universal_newlines(read_text_keep_newlines(path)?))
}

/// `read_text_shared(path, encoding="utf-8", errors="replace")` — 깨진 바이트는 U+FFFD, 범용 개행.
pub fn read_text_lossy(path: &Path) -> Result<String, FsError> {
    let bytes = read_bytes(path)?;
    Ok(universal_newlines(String::from_utf8_lossy(&bytes).into_owned()))
}

fn universal_newlines(text: String) -> String {
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text }
}

// ── 잠금 ────────────────────────────────────────────────────────────────

/// `exclusive_file_lock(lock_path, mode=mode)` — 배타 잠금을 잡은 동안 `body` 를 돌린다.
///
/// 부모 폴더를 만들고 잠금 파일을 연다(unix 는 `mode`, umask 적용). 다른 핸들이 잡고 있으면 시간 제한 없이
/// 기다린다. 열기나 잠금이 실패하면 몸통을 돌리지 않는다(잠금 자리가 링크면 따라가지 않고 열기 실패다, T-1163). 잠금 파일은 지우지 않는다. 같은 프로세스가 같은
/// 잠금을 겹쳐 잡으면 두 번째가 첫 번째를 기다려 멈춘다(겹쳐 잡지 않는 것은 호출부 규칙이다).
pub fn exclusive_file_lock<T>(
    lock_path: &Path,
    mode: u32,
    body: impl FnOnce() -> Result<T, PmError>,
) -> Result<T, PmError> {
    let file = open_lock_file(lock_path, mode).map_err(EngineError::from)?;
    file.lock().map_err(|error| EngineError::from(FsError::Lock { release: false, error }))?;
    let result = body();
    if let Err(error) = file.unlock() {
        let release = EngineError::from(FsError::Lock { release: true, error });
        return Err(match &result {
            Ok(_) => release,
            Err(body_error) => release.caused_by(body_failure_line(body_error)),
        }
        .into());
    }
    result
}

/// `exclusive_file_lock` 과 같되 잠금을 막혀 기다리지 않는다 — `try_lock` 을 `retry_interval` 마다 되풀이하고 되풀이마다(잡은
/// 직후에도 한 번) `interrupted` 를 본다. 끊겼으면 몸통을 돌리지 않고 `Ok(None)` 이다. 기다리는 동안 Ctrl+C 처리기가 신호를 깃발로
/// 바꾸는 명령(`pm update`)이 막힌 잠금 호출 안에 갇히지 않게 하는 꼴이다. Windows 의 `try_lock` 은 `LockFileEx` 에
/// `LOCKFILE_FAIL_IMMEDIATELY` 를 준 것이라 다른 핸들이 쥐었으면 바로 `WouldBlock` 이고, 콘솔 Ctrl+C 는 처리기가 깃발로 바꾸므로 같은
/// 되풀이에서 멈춘다.
pub fn exclusive_file_lock_interruptible<T>(
    lock_path: &Path,
    mode: u32,
    retry_interval: std::time::Duration,
    interrupted: &dyn Fn() -> bool,
    body: impl FnOnce() -> Result<T, PmError>,
) -> Result<Option<T>, PmError> {
    let file = open_lock_file(lock_path, mode).map_err(EngineError::from)?;
    loop {
        if interrupted() {
            return Ok(None);
        }
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(retry_interval),
            Err(std::fs::TryLockError::Error(error)) => return Err(lock_error_at(lock_path, false, error).into()),
        }
    }
    let result = if interrupted() { Ok(None) } else { body().map(Some) };
    if let Err(error) = file.unlock() {
        let release = lock_error_at(lock_path, true, error);
        return Err(match &result {
            Ok(_) => release,
            Err(body_error) => release.caused_by(body_failure_line(body_error)),
        }
        .into());
    }
    result
}

/// 잠금·해제 실패 글(경로 없는 fcntl·LockFileEx 꼴) 끝에 잠금 파일 경로를 붙인다.
fn lock_error_at(lock_path: &Path, release: bool, error: std::io::Error) -> EngineError {
    let mut engine = EngineError::from(FsError::Lock { release, error });
    engine.detail = format!("{} ({})", engine.detail, lock_path.display());
    engine
}

fn open_lock_file(lock_path: &Path, mode: u32) -> Result<std::fs::File, FsError> {
    if let Some(parent) = lock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| FsError::io(e, parent))?;
    }
    open_place_nofollow(lock_path, Place::Lock { mode }).map_err(|e| FsError::io(e, lock_path))
}

/// 링크를 따라가지 않고 여는 자리(T-1163).
#[derive(Clone, Copy)]
enum Place {
    /// `write_atomic` 의 임시 자리 — 쓰기, 만들기, 자르기(권한은 0o666 에서 umask 를 뺀 값).
    Temp,
    /// 잠금 자리 — 읽기, 쓰기, 만들기, 자르지 않음. 새로 만들 때 Unix 권한 `mode`(umask 적용).
    Lock { mode: u32 },
    /// 덧붙이는 대상 — 덧붙이기, 만들기. 새로 만들 때 Unix 권한 `mode`(umask 적용).
    Append { mode: u32 },
}

/// 자리마다의 열기 선택. `truncate` 는 임시 자리를 열면서 자를지다(Windows 는 링크 확인 뒤에 자른다).
fn place_options(place: Place, truncate: bool) -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    match place {
        Place::Temp => options.write(true).create(true).truncate(truncate),
        Place::Lock { .. } => options.read(true).write(true).create(true).truncate(false),
        Place::Append { .. } => options.append(true).create(true),
    };
    options
}

/// 끝 이름의 링크를 따라가지 않고 연다(없으면 만든다). 끝 이름이 링크(파일 링크, 끊긴 링크, 폴더 링크)면 아무것도 쓰지 않고 OS 오류다
/// (Linux ELOOP 40). 링크는 지우지 않는다.
#[cfg(unix)]
fn open_place_nofollow(path: &Path, place: Place) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = place_options(place, true);
    options.custom_flags(crate::unix_sys::O_NOFOLLOW);
    if let Place::Lock { mode } | Place::Append { mode } = place {
        options.mode(mode);
    }
    options.open(path)
}

/// 끝 이름의 링크를 따라가지 않고 연다(없으면 만든다). 끝 이름이 심볼릭 링크나 정션(`is_symlink`)이면 아무것도 쓰지 않고
/// `ERROR_STOPPED_ON_SYMLINK`(681)다. 경로로 먼저 보고, 재분석 지점을 따라가지 않는 열기 뒤 손잡이로 다시 본다(그 사이에 파일 링크가
/// 놓이면 손잡이 확인이, 정션이 놓이면 열기가 접근 거부로 막는다). 임시 자리는 확인 뒤에 자른다. 링크는 지우지 않는다.
#[cfg(windows)]
fn open_place_nofollow(path: &Path, place: Place) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    if let Place::Lock { mode } | Place::Append { mode } = place {
        let _unused_on_this_platform = mode;
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => return Err(std::io::Error::from_raw_os_error(win::ERROR_STOPPED_ON_SYMLINK)),
        Ok(_) => {}
        Err(error) if is_absent(&error) => {}
        Err(error) => return Err(error),
    }
    let mut options = place_options(place, false);
    options.custom_flags(win::FILE_FLAG_OPEN_REPARSE_POINT);
    let file = options.open(path)?;
    if file.metadata()?.file_type().is_symlink() {
        return Err(std::io::Error::from_raw_os_error(win::ERROR_STOPPED_ON_SYMLINK));
    }
    if let Place::Temp = place {
        file.set_len(0)?;
    }
    Ok(file)
}

/// `board_lock(home)` — 티켓 쓰기 명령의 직렬화 잠금(`home.local_dir/board.lock`).
pub fn board_lock<T>(home: &Home, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
    exclusive_file_lock(&home.local_dir.join(BOARD_LOCK_NAME), DEFAULT_LOCK_MODE, body)
}

// ── 덧붙이기 ────────────────────────────────────────────────────────────

/// `append_atomic(path, text)` — `O_APPEND` 로 한 번 쓰고 같은 핸들에서 sync 한다. 부모 폴더는 만들지 않는다. 대상 자리가 링크면 따라가지
/// 않고 OS 오류다(T-1163).
pub fn append_atomic(path: &Path, text: &str) -> Result<(), FsError> {
    append_atomic_mode(path, text, DEFAULT_APPEND_MODE)
}

/// `append_atomic(path, text, mode=mode)` — 새로 만들 때의 권한(unix, umask 적용)을 받는다. 이미 있는 파일의 권한은 바꾸지 않는다.
pub fn append_atomic_mode(path: &Path, text: &str, mode: u32) -> Result<(), FsError> {
    let mut file = open_place_nofollow(path, Place::Append { mode }).map_err(|e| FsError::io(e, path))?;
    write_once(&mut file, text.as_bytes(), path)?;
    file.sync_all().map_err(FsError::io_without_path)
}

/// `write` 를 한 번만 부른다. 쓴 길이가 짧으면 오류다(나머지를 이어 쓰면 다른 writer 와 섞인다).
fn write_once(writer: &mut impl Write, bytes: &[u8], path: &Path) -> Result<(), FsError> {
    let written = writer.write(bytes).map_err(FsError::io_without_path)?;
    if written < bytes.len() {
        return Err(FsError::ShortWrite { path: crate::paths::display(path), written, expected: bytes.len() });
    }
    Ok(())
}

// ── 교체와 원자 쓰기 ────────────────────────────────────────────────────

/// `atomic_replace(src, dst)` — `src` 를 `dst` 자리로 원자 교체한다. 두 경로는 절대 경로여야 한다.
///
/// Windows 는 POSIX 의미 이름 바꾸기라 std 기본 공유로 대상을 연 리더가 있어도 바뀌고 그 리더는 옛 내용을
/// 끝까지 읽는다. 실패하면 대상은 그대로이고, 되풀이하거나 다른 수단으로 내려가지 않는다.
pub fn atomic_replace(src: &Path, dst: &Path) -> Result<(), FsError> {
    assert!(src.is_absolute(), "atomic_replace 는 절대 경로만 받는다: {}", crate::paths::display(src));
    assert!(dst.is_absolute(), "atomic_replace 는 절대 경로만 받는다: {}", crate::paths::display(dst));
    replace_on_platform(src, dst)
}

#[cfg(not(windows))]
fn replace_on_platform(src: &Path, dst: &Path) -> Result<(), FsError> {
    std::fs::rename(src, dst).map_err(|error| FsError::Io {
        error,
        path: Some(crate::paths::display(src)),
        path2: Some(crate::paths::display(dst)),
    })
}

#[cfg(windows)]
fn replace_on_platform(src: &Path, dst: &Path) -> Result<(), FsError> {
    // GetFullPathNameW — `/` 구분자와 `.`·`..` 를 정규화한다(`\\?\` 접두를 붙이면 정규화가 꺼진다).
    let target = std::path::absolute(dst).map_err(|e| FsError::io(e, dst))?;
    win::rename_posix(src, &target, win::RenameMode::Replace).map_err(|failure| match failure {
        win::RenameFailure::Open(error) => FsError::io(error, src),
        win::RenameFailure::Rename(code) => FsError::Replace {
            src: crate::paths::display(src),
            dst: crate::paths::display(&target),
            code,
        },
    })
}

/// 이미 있는 대상을 덮지 않는 이름 바꾸기 — 대상 확인과 이동이 OS 호출 하나다(Python Windows `os.rename` 의
/// `MoveFileExW(src, dst, 0)` 처럼 대상 이름이 있으면 OS 가 `ERROR_ALREADY_EXISTS`(183)로 거절한다). 원본을 먼저 열므로
/// 원본이 없으면 대상과 상관없이 그 OS 오류다. 폴더와 링크는 그 자체를 옮긴다.
#[cfg(windows)]
pub(crate) fn rename_no_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
    let target = std::path::absolute(dst)?;
    win::rename_posix(src, &target, win::RenameMode::NoReplace).map_err(|failure| match failure {
        win::RenameFailure::Open(error) => error,
        win::RenameFailure::Rename(code) => std::io::Error::from_raw_os_error(code),
    })
}

/// 같은 폴더의 `파일이름.tmp`(Python `path.with_suffix(path.suffix + ".tmp")`).
fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(TEMP_SUFFIX);
    PathBuf::from(name)
}

/// 임시 파일에 다 쓰고 `atomic_replace` 로 바꿔 끼운다. 실패하면 임시 파일을 지운다. 부모 폴더는 만들지 않는다. 임시 자리가 링크면
/// 따라가지 않고 아무것도 쓰지 않은 채 OS 오류다(링크는 그대로 둔다, T-1163).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FsError> {
    let temp = temp_path(path);
    let mut file = open_place_nofollow(&temp, Place::Temp).map_err(|e| FsError::io(e, &temp))?;
    let written = file.write_all(bytes).map_err(FsError::io_without_path);
    drop(file);
    match written.and_then(|()| atomic_replace(&temp, path)) {
        Ok(()) => Ok(()),
        Err(error) => match std::fs::remove_file(&temp) {
            Ok(()) => Err(error),
            Err(cleanup) => Err(FsError::TempLeft {
                error: Box::new(error),
                temp: crate::paths::display(&temp),
                cleanup: Box::new(FsError::io(cleanup, &temp)),
            }),
        },
    }
}

/// 훅 파일 권한(Unix). umask 와 상관없이 이 값으로 맞춘다 — 실행 비트가 없으면 git 이 훅을 조용히 건너뛴다.
const HOOK_FILE_MODE: u32 = 0o755;
/// 훅 임시 파일 이름의 차례(한 프로세스 안에서 겹치지 않게).
static HOOK_TEMP_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 같은 폴더의 `.<이름>.<pid>.<차례>.tmp` — git 이 실행하지 않는 이름이고 동시 설치가 서로의 임시 파일을 자르지 않는다.
fn hook_temp_path(path: &Path) -> PathBuf {
    let sequence = HOOK_TEMP_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!(".{name}.{}.{sequence}{TEMP_SUFFIX}", std::process::id()))
}

/// 훅 파일 쓰기 — 같은 폴더의 새 임시 파일(`create_new`)에 다 쓰고 Unix 는 0755 로 맞춘 뒤 `atomic_replace` 로 바꿔 끼운다. 이름
/// 바꾸기라 돌고 있는 훅은 옛 파일을 끝까지 읽는다. 실패하면 임시 파일을 지우고 오류를 올린다(지우기도 실패하면 `TempLeft`). 부모
/// 폴더는 만들지 않는다. 상대 경로는 현재 폴더 기준이다.
pub fn write_hook_atomic(path: &Path, bytes: &[u8]) -> Result<(), FsError> {
    let target = absolute_path(path)?;
    let temp = hook_temp_path(&target);
    let written = write_new_temp(&temp, bytes, HOOK_FILE_MODE).and_then(|()| set_hook_mode(&temp)).and_then(|()| atomic_replace(&temp, &target));
    match written {
        Ok(()) => Ok(()),
        Err(error) => match std::fs::remove_file(&temp) {
            Ok(()) => Err(error),
            Err(cleanup) if is_absent(&cleanup) => Err(error),
            Err(cleanup) => Err(FsError::TempLeft {
                error: Box::new(error),
                temp: crate::paths::display(&temp),
                cleanup: Box::new(FsError::io(cleanup, &temp)),
            }),
        },
    }
}

#[cfg(unix)]
fn set_hook_mode(temp: &Path) -> Result<(), FsError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(temp, std::fs::Permissions::from_mode(HOOK_FILE_MODE)).map_err(|error| FsError::io(error, temp))
}

/// Windows 는 실행 비트가 없다(Git for Windows 는 훅을 sh 로 돌리고 실행 비트를 보지 않는다).
#[cfg(not(unix))]
fn set_hook_mode(_temp: &Path) -> Result<(), FsError> {
    Ok(())
}

/// 잠금 안 기록 교체 — `temp` 를 새로 만들어(남은 것은 먼저 지운다) `bytes` 를 그대로 쓰고 `atomic_replace` 로 `target` 에 바꿔
/// 끼운다. 새 파일 권한은 unix `unix_mode` 에서 umask 를 뺀 값이고(기존 파일 권한을 잇지 않는다), 부모 폴더는 만들지 않는다.
/// 실패하면 임시 파일을 지우고, 지우기도 실패하면 `TempLeft` 다. 상대 경로는 현재 폴더 기준으로 절대 경로로 바꾼 뒤 쓴다
/// (Python 판과 같다).
///
/// 임시 이름이 고정이라 부르는 쪽이 그 기록의 잠금을 쥔 채로 부른다(잠금 밖 동시 교체는 서로의 임시 파일을 지운다).
/// log 교체(`log_store::replace_atomic`), raw 기록, 리뷰 라운드 기록이 함께 쓴다.
pub fn replace_via_temp(target: &Path, temp: &Path, bytes: &[u8], unix_mode: u32) -> Result<(), FsError> {
    let target = absolute_path(target)?;
    let temp = absolute_path(temp)?;
    let temp = temp.as_path();
    match write_new_temp(temp, bytes, unix_mode).and_then(|()| atomic_replace(temp, &target)) {
        Ok(()) => Ok(()),
        Err(error) => match std::fs::remove_file(temp) {
            Ok(()) => Err(error),
            Err(cleanup) if is_absent(&cleanup) => Err(error),
            Err(cleanup) => Err(FsError::TempLeft {
                error: Box::new(error),
                temp: crate::paths::display(temp),
                cleanup: Box::new(FsError::io(cleanup, temp)),
            }),
        },
    }
}

/// 임시 파일을 새로 만들어(남은 것은 먼저 지운다) 바이트를 그대로 쓴다.
fn write_new_temp(temp: &Path, bytes: &[u8], unix_mode: u32) -> Result<(), FsError> {
    match std::fs::remove_file(temp) {
        Ok(()) => {}
        Err(error) if is_absent(&error) => {}
        Err(error) => return Err(FsError::io(error, temp)),
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, unix_mode);
    #[cfg(not(unix))]
    let _unused_on_this_platform = unix_mode;
    let mut file = options.open(temp).map_err(|error| FsError::io(error, temp))?;
    file.write_all(bytes).map_err(|error| FsError::io(error, temp))
}

/// 기존 파일 권한을 이어 같은 폴더 `.<이름>.<pid>.tmp` 에 바이트 그대로 쓰고 `replace_via_temp` 로 원자 교체한다(R5-02 설계 서명).
/// 기존 파일이 없으면 그 OS 오류다. 임시 파일은 umask 에 깎일 수 있어 교체 뒤 기존 권한을 한 번 더 건다. 상대 경로는 현재 폴더
/// 기준이다(`replace_via_temp`).
pub fn rewrite_keep_mode(path: &Path, bytes: &[u8]) -> Result<(), FsError> {
    let permissions = std::fs::metadata(path).map_err(|error| FsError::io(error, path))?.permissions();
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    #[cfg(unix)]
    let mode = std::os::unix::fs::PermissionsExt::mode(&permissions) & 0o7777;
    #[cfg(not(unix))]
    let mode = DEFAULT_LOCK_MODE;
    replace_via_temp(path, &temp, bytes, mode)?;
    std::fs::set_permissions(path, permissions).map_err(|error| FsError::io(error, path))
}

/// `write_json_atomic(path, data)` — `json.dumps(data)` 기본 꼴(한 줄, ASCII)을 `write_atomic` 으로 쓴다. 실패하면 임시 파일을
/// 지운다(Python 판은 `<이름>.tmp` 를 남긴다, D5). 상대 경로는 현재 폴더 기준이다.
pub fn write_json_atomic(path: &Path, data: &pm_pycompat::pyjson::JValue) -> Result<(), FsError> {
    let text = pm_pycompat::pyjson::dumps_ascii(data, pm_pycompat::pyjson::JsonLayout::OneLine);
    write_atomic(&absolute_path(path)?, text.as_bytes())
}

/// `std::path::absolute` — 상대 경로는 현재 폴더 기준(링크는 풀지 않는다). 실패는 그 경로의 OS 오류다.
fn absolute_path(path: &Path) -> Result<PathBuf, FsError> {
    std::path::absolute(path).map_err(|error| FsError::io(error, path))
}

// ── 강제 지우기 ─────────────────────────────────────────────────────────

/// `force_unlink(path, missing_ok=...)` — 지우거나 `FORCE_DELETE_RETRIES` 회 시도 뒤 오류다.
///
/// unix 는 시도가 실패할 때마다 대상과 부모의 쓰기 권한을 푼다. Windows 는 std `remove_file` 이 읽기 전용
/// 파일을 지운다. 없는 파일은 `missing_ok` 가 참일 때만 성공이다.
pub fn force_unlink(path: &Path, missing_ok: bool) -> Result<(), FsError> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let error = match std::fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return if missing_ok { Ok(()) } else { Err(FsError::io(e, path)) };
            }
            Err(e) => e,
        };
        // 마지막 시도의 권한 풀기 실패만 싣는다(`last` 와 같은 시도).
        #[cfg(unix)]
        let clear_failures = clear_delete_block(path);
        #[cfg(not(unix))]
        let clear_failures = Vec::new();
        if attempt >= FORCE_DELETE_RETRIES {
            return Err(FsError::Cleanup {
                path: crate::paths::display(path),
                tree: false,
                attempts: FORCE_DELETE_RETRIES,
                last: Box::new(FsError::io(error, path)),
                clear_failures,
            });
        }
        std::thread::sleep(FORCE_DELETE_RETRY_WAIT);
    }
}

/// `_clear_delete_block` — 부모와 대상의 권한에 사용자 읽기·쓰기(폴더는 탐색도)를 더한다. 심볼릭 링크는
/// 건너뛴다. 읽기·바꾸기 실패는 모아 돌려준다(지우기가 끝내 실패하면 원인 줄이 된다).
#[cfg(unix)]
fn clear_delete_block(path: &Path) -> Vec<FsError> {
    use std::os::unix::fs::PermissionsExt;
    const PERMISSION_BITS: u32 = 0o7777;
    const OWNER_READ_WRITE: u32 = 0o600;
    const OWNER_SEARCH: u32 = 0o100;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut failures = Vec::new();
    for target in [parent, path] {
        let metadata = match std::fs::symlink_metadata(target) {
            Ok(metadata) => metadata,
            Err(e) => {
                failures.push(FsError::io(e, target));
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let mut mode = (metadata.permissions().mode() & PERMISSION_BITS) | OWNER_READ_WRITE;
        if metadata.is_dir() {
            mode |= OWNER_SEARCH;
        }
        if let Err(e) = std::fs::set_permissions(target, std::fs::Permissions::from_mode(mode)) {
            failures.push(FsError::io(e, target));
        }
    }
    failures
}

// ── Windows ─────────────────────────────────────────────────────────────

/// UTF-16 경로에 `\\?\` 접두를 붙인다. 이미 `\\?\`·`\\.\` 면 그대로, UNC(`\\서버\…`)는 `\\?\UNC\서버\…`.
#[cfg(any(windows, test))]
fn to_verbatim(wide: &[u16]) -> Vec<u16> {
    let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    let verbatim = units(r"\\?\");
    if wide.starts_with(&verbatim) || wide.starts_with(&units(r"\\.\")) {
        return wide.to_vec();
    }
    let mut out = if wide.starts_with(&units(r"\\")) {
        let mut out = units(r"\\?\UNC\");
        out.extend_from_slice(&wide[2..]);
        out
    } else {
        let mut out = verbatim;
        out.extend_from_slice(wide);
        out
    };
    out.shrink_to_fit();
    out
}

#[cfg(windows)]
mod win {
    //! 손으로 적은 kernel32 선언(의존 없음). `windows-sys` 최신 판은 고정 도구(gnu 1.95.0)에서 빌드되지 않는다.
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    type Handle = *mut c_void;
    const DELETE: u32 = 0x0001_0000; // winnt.h
    const SYNCHRONIZE: u32 = 0x0010_0000; // winnt.h
    const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4; // READ, WRITE, DELETE
    const FILE_RENAME_INFO_EX: i32 = 22; // FILE_INFO_BY_HANDLE_CLASS::FileRenameInfoEx
    const FILE_RENAME_FLAG_REPLACE_IF_EXISTS: u32 = 0x1;
    const FILE_RENAME_FLAG_POSIX_SEMANTICS: u32 = 0x2;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // 폴더도 연다
    pub(super) const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000; // 링크를 따라가지 않는다
    /// 링크를 만나 멈췄다(winerror.h `ERROR_STOPPED_ON_SYMLINK`).
    pub(super) const ERROR_STOPPED_ON_SYMLINK: i32 = 681;

    /// `Replace` 는 대상이 있으면 바꿔 끼우고(원자 쓰기), `NoReplace` 는 대상이 있으면 OS 가 거절하며 폴더·링크도 그 자체를 옮긴다.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum RenameMode {
        Replace,
        NoReplace,
    }

    #[repr(C)]
    pub(super) struct FileRenameInfo {
        pub(super) flags: u32,             // union { BOOLEAN ReplaceIfExists; DWORD Flags; }
        pub(super) root_directory: Handle, // null 이면 file_name 은 완전 수식 경로
        pub(super) file_name_length: u32,  // 바이트 수, 끝 NUL 제외
        pub(super) file_name: [u16; 1],    // 가변 길이
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileInformationByHandle(file: Handle, class: i32, info: *const c_void, size: u32) -> i32;
    }

    pub(super) enum RenameFailure {
        Open(io::Error),
        Rename(i32),
    }

    /// `target` 은 `std::path::absolute` 를 거친 경로다. 버퍼에는 `\\?\` 접두를 붙인 꼴을 넣는다.
    pub(super) fn rename_posix(src: &Path, target: &Path, mode: RenameMode) -> Result<(), RenameFailure> {
        let (open_flags, rename_flags) = match mode {
            RenameMode::Replace => (0, FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS),
            RenameMode::NoReplace => (FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, FILE_RENAME_FLAG_POSIX_SEMANTICS),
        };
        let source = std::fs::OpenOptions::new()
            .access_mode(DELETE | SYNCHRONIZE)
            .share_mode(FILE_SHARE_ALL)
            .custom_flags(open_flags)
            .open(src)
            .map_err(RenameFailure::Open)?;
        let wide = super::to_verbatim(&target.as_os_str().encode_wide().collect::<Vec<u16>>());
        let name_offset = std::mem::offset_of!(FileRenameInfo, file_name);
        let size = (name_offset + (wide.len() + 1) * 2).max(std::mem::size_of::<FileRenameInfo>());
        let mut buf = vec![0u64; size.div_ceil(8)]; // 8바이트 정렬, 0 으로 채워 끝 NUL 이 들어간다
        let info = buf.as_mut_ptr() as *mut FileRenameInfo;
        // SAFETY: buf 는 size 바이트 이상이고 8바이트 정렬이라 FileRenameInfo 머리를 담는다. 이름은
        // name_offset 부터 wide.len() 개만 쓰고 그 뒤 한 칸(끝 NUL)도 buf 안이다. source 핸들은 호출 동안 산다.
        let ok = unsafe {
            (*info).flags = rename_flags;
            (*info).root_directory = std::ptr::null_mut();
            (*info).file_name_length = (wide.len() * 2) as u32;
            let name = (buf.as_mut_ptr() as *mut u8).add(name_offset) as *mut u16;
            std::ptr::copy_nonoverlapping(wide.as_ptr(), name, wide.len());
            SetFileInformationByHandle(
                source.as_raw_handle() as Handle,
                FILE_RENAME_INFO_EX,
                buf.as_ptr() as *const c_void,
                size as u32,
            )
        };
        if ok == 0 {
            // 원본 핸들을 닫기 전에 읽는다(CloseHandle 이 마지막 오류 번호를 바꿀 수 있다).
            let code = io::Error::last_os_error().raw_os_error().expect("last_os_error 는 OS 번호를 갖는다");
            return Err(RenameFailure::Rename(code));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    /// F-004: 권한 0o640 파일을 고쳐 써도 바이트와 권한이 같고 임시 파일이 남지 않는다. 상대 경로도 받는다(panic 하지 않는다).
    #[test]
    fn rewrite_keep_mode_keeps_mode_and_bytes() {
        let d = TempDir::new();
        let path = d.path().join("state.md");
        std::fs::write(&path, "old\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
        rewrite_keep_mode(&path, "새 글\r\n".as_bytes()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), "새 글\r\n".as_bytes());
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions()) & 0o7777, 0o640);
        let names: Vec<String> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["state.md"]);
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
        let depth = cwd.strip_prefix(&workspace).unwrap().components().count();
        let relative: PathBuf = std::iter::repeat_n(Path::new(".."), depth).collect::<PathBuf>().join(path.strip_prefix(&workspace).unwrap());
        assert!(relative.is_relative());
        rewrite_keep_mode(&relative, b"relative\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"relative\n");
        assert!(matches!(rewrite_keep_mode(Path::new("no-such-dir/none.md"), b"x"), Err(FsError::Io { .. })));
    }
    use std::io::Read;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// 부모 기술자 기준 지우기 시험의 권한 되돌리기 — 시험이 실패해도(끝날 때) 바꾼 폴더를 0700 으로 되돌려 임시 폴더가 지워지게 한다.
    #[cfg(unix)]
    struct RestoreModes(Vec<PathBuf>);

    #[cfg(unix)]
    impl Drop for RestoreModes {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            for path in &self.0 {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
            }
        }
    }

    #[cfg(unix)]
    fn chmod(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// 권한이 지우기를 막는 환경인가(root 면 권한 시험이 아무것도 보지 못하므로 실패로 끝낸다).
    #[cfg(unix)]
    fn require_enforced_permissions(scratch: &Path) {
        let probe = scratch.join("enforce-probe");
        std::fs::create_dir_all(probe.join("inner")).unwrap();
        chmod(&probe, 0o500);
        let removed = std::fs::remove_dir(probe.join("inner"));
        chmod(&probe, 0o700);
        std::fs::remove_dir_all(&probe).unwrap();
        assert!(removed.is_err(), "권한이 지우기를 막지 않는 환경(root 등) — 권한 시험이 아무것도 보지 못한다");
    }

    /// R3-01 `test_force_rmtree_bound_to_a_parent_fd_clears_a_read_only_subtree` — 읽기 전용 하위(0500)도 푼다.
    #[cfg(unix)]
    #[test]
    fn force_rmtree_at_clears_a_read_only_subtree() {
        let d = TempDir::new();
        require_enforced_permissions(d.path());
        let attempt = d.path().join("attempt");
        let read_only = attempt.join("pytest_full").join("ro");
        std::fs::create_dir_all(&read_only).unwrap();
        std::fs::write(read_only.join("inner.txt"), "green").unwrap();
        let _restore = RestoreModes(vec![read_only.clone()]);
        chmod(&read_only, 0o500);
        assert!(std::fs::remove_dir_all(&attempt).is_err(), "맨 지우기는 읽기 전용 하위에서 실패해야 한다");
        let parent = crate::unix_sys::open_dir(d.path()).unwrap();
        force_rmtree_at(&parent, std::ffi::OsStr::new("attempt"), &attempt).unwrap();
        assert!(!attempt.exists(), "지운 뒤에도 트리가 남음");
    }

    /// R3-01 `…_treats_absence_as_success` — 없는 이름은 성공이다.
    #[cfg(unix)]
    #[test]
    fn force_rmtree_at_treats_absence_as_success() {
        let d = TempDir::new();
        let parent = crate::unix_sys::open_dir(d.path()).unwrap();
        force_rmtree_at(&parent, std::ffi::OsStr::new("never-existed"), &d.path().join("never-existed")).unwrap();
    }

    /// R3-01 `…_clears_an_unreadable_subdirectory` — 읽을 수 없는 하위 폴더(0000)도 풀고 지운다.
    #[cfg(unix)]
    #[test]
    fn force_rmtree_at_clears_an_unreadable_subdirectory() {
        let d = TempDir::new();
        require_enforced_permissions(d.path());
        let attempt = d.path().join("attempt");
        let unreadable = attempt.join("pytest_full").join("unreadable");
        std::fs::create_dir_all(&unreadable).unwrap();
        std::fs::write(unreadable.join("inner.txt"), "green").unwrap();
        let _restore = RestoreModes(vec![unreadable.clone()]);
        chmod(&unreadable, 0o000);
        let parent = crate::unix_sys::open_dir(d.path()).unwrap();
        force_rmtree_at(&parent, std::ffi::OsStr::new("attempt"), &attempt).unwrap();
        assert!(!attempt.exists(), "지운 뒤에도 트리가 남음");
    }

    /// R3-01 `…_does_not_follow_a_swapped_intermediate_symlink`(바꿔 옮김: 훅 바꿔치기 대신 미리 둔 중간 링크) — 트리 안 링크는
    /// 링크 자신만 지우고 트리 밖 파일과 권한은 그대로다(S6).
    #[cfg(unix)]
    #[test]
    fn force_rmtree_at_does_not_follow_a_swapped_intermediate_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new();
        let attempt = d.path().join("attempt");
        std::fs::create_dir_all(attempt.join("y")).unwrap();
        std::fs::write(attempt.join("y").join("inner.txt"), "green").unwrap();
        let outside = d.path().join("victim");
        std::fs::create_dir_all(outside.join("ro")).unwrap();
        std::fs::write(outside.join("ro").join("inner.txt"), "남의 파일").unwrap();
        let _restore = RestoreModes(vec![outside.join("ro")]);
        chmod(&outside.join("ro"), 0o500);
        std::os::unix::fs::symlink(&outside, attempt.join("x")).unwrap();
        let parent = crate::unix_sys::open_dir(d.path()).unwrap();
        force_rmtree_at(&parent, std::ffi::OsStr::new("attempt"), &attempt).unwrap();
        assert!(!attempt.exists());
        assert_eq!(std::fs::read_to_string(outside.join("ro").join("inner.txt")).unwrap(), "남의 파일");
        assert_eq!(std::fs::metadata(outside.join("ro")).unwrap().permissions().mode() & 0o777, 0o500);
    }

    /// D9 — 이름을 보는 stat 이 없음 밖(`EACCES`)으로 실패하면 성공으로 끝내지 않고 오류다(Python 은 어떤 실패든 성공).
    #[cfg(unix)]
    #[test]
    fn force_rmtree_at_stat_failure_is_an_error() {
        let d = TempDir::new();
        require_enforced_permissions(d.path());
        let locked = d.path().join("locked");
        std::fs::create_dir_all(locked.join("attempt")).unwrap();
        let parent = crate::unix_sys::open_dir(&locked).unwrap();
        let _restore = RestoreModes(vec![locked.clone()]);
        chmod(&locked, 0o600);
        let error = force_rmtree_at(&parent, std::ffi::OsStr::new("attempt"), &locked.join("attempt")).unwrap_err();
        assert_eq!(error.type_name(), "PermissionError", "{error}");
        chmod(&locked, 0o700);
        assert!(locked.join("attempt").is_dir(), "stat 실패 뒤 지우기를 하지 않는다");
    }

    /// 정체성은 링크를 따라가지 않는다(링크와 그 대상은 다르다). 같은 항목은 같은 값이다.
    #[test]
    fn file_identity_nofollow_does_not_follow_links() {
        let d = TempDir::new();
        let target = d.path().join("target");
        std::fs::create_dir(&target).unwrap();
        assert_eq!(file_identity_nofollow(&target).unwrap(), file_identity_nofollow(&target).unwrap());
        assert!(file_identity_nofollow(&d.path().join("absent")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, d.path().join("link")).unwrap();
            assert_ne!(file_identity_nofollow(&target).unwrap(), file_identity_nofollow(&d.path().join("link")).unwrap());
        }
    }

    /// 다른 스레드가 끝나지 않았음을 보는 시간.
    const STILL_WAITING: Duration = Duration::from_millis(300);
    const FINISH_LIMIT: Duration = Duration::from_secs(10);
    const POLL: Duration = Duration::from_millis(50);

    fn msg(bytes: &[u8]) -> String {
        let e = std::str::from_utf8(bytes).unwrap_err();
        utf8_error_message(bytes, &e)
    }

    fn shown(path: &Path) -> String {
        crate::paths::display(path)
    }

    #[cfg(target_os = "linux")]
    fn quoted(path: &Path) -> String {
        py_repr_str(&shown(path))
    }

    /// Windows 시험의 TempDir 은 `canonicalize` 로 `\\?\` 접두가 붙는다. 접두 없는 경로가 필요한 시험이 뗀다.
    #[cfg(windows)]
    fn plain(path: &Path) -> PathBuf {
        let text = shown(path);
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// 이 프로세스의 umask — 권한 0o777 로 만든 파일의 권한에서 얻는다.
    #[cfg(unix)]
    fn umask(dir: &Path) -> u32 {
        use std::os::unix::fs::OpenOptionsExt;
        let probe = dir.join("umask-probe");
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o777).open(&probe).unwrap();
        let mask = !mode_of(&probe) & 0o777;
        std::fs::remove_file(&probe).unwrap();
        mask
    }

    fn wait_finished<T>(handle: &std::thread::JoinHandle<T>) -> bool {
        let start = Instant::now();
        while start.elapsed() < FINISH_LIMIT {
            if handle.is_finished() {
                return true;
            }
            std::thread::sleep(POLL);
        }
        false
    }

    fn engine_of(error: PmError) -> EngineError {
        match error {
            PmError::Engine(engine) => engine,
            PmError::Reject(message) => panic!("엔진 오류가 아니라 거절이다: {message}"),
        }
    }

    /// Windows 시스템 글의 끝 정리는 CPython 규칙(끝의 U+0020 이하 글자와 마침표를 뗌)이다. 언어에 기대지 않게 꼴만 본다.
    #[test]
    fn win32_message_drops_trailing_dots_and_blanks_like_python() {
        assert_eq!(win32_message("Access is denied.\r\n"), "Access is denied");
        assert_eq!(win32_message("파일이 이미 있으므로 만들 수 없습니다."), "파일이 이미 있으므로 만들 수 없습니다");
        assert_eq!(win32_message("끝. . \t\u{1}"), "끝");
        assert_eq!(win32_message("가운데. 마침표는 둔다"), "가운데. 마침표는 둔다");
        assert_eq!(win32_message("...\n"), "");
        assert_eq!(win32_message("끝 공백 아님\u{a0}"), "끝 공백 아님\u{a0}", "U+00A0 은 U+0020 보다 커서 둔다");
    }

    /// Windows 의 실제 시스템 글(번호 2, 3, 5, 183) — `[WinError N] ` 뒤 글은 std 글에서 끝 정리만 한 것이고 마침표·공백으로 끝나지 않는다.
    #[cfg(windows)]
    #[test]
    fn windows_error_text_ends_like_python() {
        for code in [2, 3, 5, 183] {
            let error = std::io::Error::from_raw_os_error(code);
            let text = os_error_text(&error);
            let std_text = error.to_string();
            let description = std_text.split(" (os error").next().unwrap();
            assert_eq!(text, format!("[WinError {code}] {}", win32_message(description)));
            let last = text.chars().last().unwrap();
            assert!(last != '.' && last > ' ', "{code}: {text:?}");
        }
    }

    #[test]
    fn exists_missing_and_under_file_are_false() {
        let d = TempDir::new();
        let file = d.path().join("file");
        std::fs::write(&file, "x").unwrap();
        std::fs::create_dir(d.path().join("dir")).unwrap();
        assert!(is_file(&file).unwrap() && !is_dir(&file).unwrap());
        assert!(is_dir(&d.path().join("dir")).unwrap() && !is_file(&d.path().join("dir")).unwrap());
        for absent in [d.path().join("nope"), d.path().join("nope/deeper"), file.join("under-file")] {
            assert!(!is_dir(&absent).unwrap(), "{}", shown(&absent));
            assert!(!is_file(&absent).unwrap(), "{}", shown(&absent));
        }
    }

    /// Windows 에서 이름으로 쓸 수 없는 글자가 든 경로는 없는 경로다(오류 123). 다른 OS 에서는 그 번호가 다른 오류라 없음이 아니다.
    #[test]
    fn windows_invalid_name_is_absent() {
        assert_eq!(is_absent(&std::io::Error::from_raw_os_error(WINDOWS_ERROR_INVALID_NAME)), cfg!(windows));
        #[cfg(windows)]
        {
            let d = TempDir::new();
            for name in ["recursive:", "a|b", "quote\"d", "<angle>"] {
                let invalid = d.path().join(name);
                assert!(!is_dir(&invalid).unwrap(), "{}", shown(&invalid));
                assert!(!is_file(&invalid).unwrap(), "{}", shown(&invalid));
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn exists_unreadable_parent_is_permission_error() {
        let d = TempDir::new();
        let locked = d.path().join("locked");
        std::fs::create_dir_all(locked.join("inner")).unwrap();
        set_mode(&locked, 0o000);
        let result = (is_dir(&locked.join("inner")), is_file(&locked.join("inner")));
        set_mode(&locked, 0o755);
        for error in [result.0.unwrap_err(), result.1.unwrap_err()] {
            assert_eq!(error.type_name(), "PermissionError");
            assert_eq!(
                error.to_string(),
                format!("[Errno 13] Permission denied: {}", py_repr_str(&shown(&locked.join("inner"))))
            );
        }
    }

    // 기대 문구는 CPython 3.12 `bytes.decode("utf-8")` 실측값이다.
    #[test]
    fn decode_messages_match_python() {
        assert_eq!(msg(b"ab\xff"), "'utf-8' codec can't decode byte 0xff in position 2: invalid start byte");
        assert_eq!(msg(b"a\xe2\x28\xa1"), "'utf-8' codec can't decode byte 0xe2 in position 1: invalid continuation byte");
        assert_eq!(msg(b"a\xe2\x82"), "'utf-8' codec can't decode bytes in position 1-2: unexpected end of data");
        assert_eq!(msg(b"a\xe2"), "'utf-8' codec can't decode byte 0xe2 in position 1: unexpected end of data");
        assert_eq!(msg(b"a\xe2\x82\x28"), "'utf-8' codec can't decode bytes in position 1-2: invalid continuation byte");
        assert_eq!(msg(b"\xf0\x9f\x98\x00"), "'utf-8' codec can't decode bytes in position 0-2: invalid continuation byte");
    }

    // ── 잠금 ──

    #[test]
    fn lock_creates_parent_and_file_with_mode() {
        let d = TempDir::new();
        let restricted = d.path().join("nested/dir/r.lock");
        let default = d.path().join("other/d.lock");
        exclusive_file_lock(&restricted, 0o600, || Ok(())).unwrap();
        exclusive_file_lock(&default, DEFAULT_LOCK_MODE, || Ok(())).unwrap();
        assert!(d.path().join("nested/dir").is_dir());
        assert_eq!(std::fs::metadata(&restricted).unwrap().len(), 0);
        assert_eq!(std::fs::metadata(&default).unwrap().len(), 0);
        #[cfg(unix)]
        {
            let mask = umask(d.path());
            assert_eq!(mode_of(&restricted), 0o600 & !mask);
            assert_eq!(mode_of(&default), 0o644 & !mask);
        }
    }

    #[test]
    fn lock_releases_after_body_ok_and_err() {
        let d = TempDir::new();
        let lock = d.path().join("x.lock");
        let probe = || {
            let other = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
            other.try_lock().unwrap();
            other.unlock().unwrap();
        };
        assert_eq!(exclusive_file_lock(&lock, DEFAULT_LOCK_MODE, || Ok(7)).unwrap(), 7);
        probe();
        let refused = exclusive_file_lock(&lock, DEFAULT_LOCK_MODE, || -> Result<(), PmError> {
            Err(PmError::Reject("[중단] 몸통 거절".into()))
        });
        match refused {
            Err(PmError::Reject(message)) => assert_eq!(message, "[중단] 몸통 거절"),
            other => panic!("거절이 그대로 와야 한다: {other:?}"),
        }
        probe();
    }

    #[test]
    fn lock_open_failure_skips_body() {
        let d = TempDir::new();
        let lock = d.path().join("adir");
        std::fs::create_dir(&lock).unwrap();
        let mut ran = false;
        let error = engine_of(
            exclusive_file_lock(&lock, DEFAULT_LOCK_MODE, || {
                ran = true;
                Ok(())
            })
            .unwrap_err(),
        );
        assert!(!ran, "잠금을 못 잡으면 몸통이 돌지 않는다");
        #[cfg(target_os = "linux")]
        {
            assert_eq!(error.kind, "IsADirectoryError");
            assert_eq!(error.detail, format!("[Errno 21] Is a directory: {}", quoted(&lock)));
        }
        #[cfg(windows)]
        assert_eq!(error.kind, "PermissionError");
    }

    #[test]
    fn lock_file_survives() {
        let d = TempDir::new();
        let lock = d.path().join("keep.lock");
        exclusive_file_lock(&lock, DEFAULT_LOCK_MODE, || Ok(())).unwrap();
        assert!(lock.is_file());
    }

    #[test]
    fn lock_excludes_other_handle_in_process() {
        let d = TempDir::new();
        let lock = d.path().join("x.lock");
        let (held_tx, held_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let holder_path = lock.clone();
        let holder = std::thread::spawn(move || {
            exclusive_file_lock(&holder_path, DEFAULT_LOCK_MODE, || {
                held_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
            .unwrap()
        });
        held_rx.recv().unwrap();
        let other = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
        assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        drop(other);
        let waiter_path = lock.clone();
        let waiter = std::thread::spawn(move || exclusive_file_lock(&waiter_path, DEFAULT_LOCK_MODE, || Ok(())).unwrap());
        std::thread::sleep(STILL_WAITING);
        assert!(!waiter.is_finished(), "다른 핸들이 잡은 동안 기다려야 한다");
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(wait_finished(&waiter), "놓은 뒤에는 잡아야 한다");
        waiter.join().unwrap();
    }

    #[test]
    fn lock_failure_text_matches_python() {
        let error = |n| std::io::Error::from_raw_os_error(n);
        assert_eq!(
            lock_failure_text(Os::Windows, false, &error(33)),
            "Windows 배타 파일락 획득 실패 — LockFileEx WinError 33"
        );
        assert_eq!(
            lock_failure_text(Os::Windows, true, &error(158)),
            "Windows 배타 파일락 해제 실패 — UnlockFileEx WinError 158"
        );
        #[cfg(target_os = "linux")]
        assert_eq!(lock_failure_text(Os::Other, false, &error(37)), "[Errno 37] No locks available");
    }

    #[test]
    fn windows_sharing_and_lock_violations_are_permission_errors() {
        use std::io::ErrorKind;
        use ErrorNumbering::{Linux, Windows};
        // 기대 이름은 Python 3.12 실측(번호 전 범위는 conf_parity 의 os_error_* 자료가 본다).
        assert_eq!(io_type_name_for(Windows, ErrorKind::Other, Some(32)), "PermissionError");
        assert_eq!(io_type_name_for(Windows, ErrorKind::Other, Some(33)), "PermissionError");
        assert_eq!(io_type_name_for(Windows, ErrorKind::PermissionDenied, Some(5)), "PermissionError");
        assert_eq!(io_type_name_for(Windows, ErrorKind::NotFound, Some(2)), "FileNotFoundError");
        assert_eq!(io_type_name_for(Linux, ErrorKind::BrokenPipe, Some(32)), "BrokenPipeError");
    }

    #[test]
    fn other_unix_errno_names_follow_error_kinds() {
        use std::io::ErrorKind;
        use ErrorNumbering::{Linux, OtherUnix};
        // macOS 의 EAGAIN 35·ECONNRESET 54·ETIMEDOUT 60 은 std 가 종류를 준다. Python 3.12 는 각 하위 클래스다.
        assert_eq!(io_type_name_for(OtherUnix, ErrorKind::WouldBlock, Some(35)), "BlockingIOError");
        assert_eq!(io_type_name_for(OtherUnix, ErrorKind::ConnectionReset, Some(54)), "ConnectionResetError");
        assert_eq!(io_type_name_for(OtherUnix, ErrorKind::TimedOut, Some(60)), "TimeoutError");
        // 종류가 없는 ESRCH·ECHILD 는 Unix 공통 번호다.
        assert_eq!(io_type_name_for(OtherUnix, ErrorKind::Other, Some(3)), "ProcessLookupError");
        assert_eq!(io_type_name_for(OtherUnix, ErrorKind::Other, Some(10)), "ChildProcessError");
        // ESHUTDOWN 108·EALREADY 114·EINPROGRESS 115 는 Linux 번호라 다른 Unix 에서는 이름을 바꾸지 않는다.
        for errno in [108, 114, 115] {
            assert_eq!(io_type_name_for(OtherUnix, ErrorKind::Other, Some(errno)), "OSError", "{errno}");
        }
        assert_eq!(io_type_name_for(Linux, ErrorKind::Other, Some(108)), "BrokenPipeError");
        assert_eq!(io_type_name_for(Linux, ErrorKind::Other, Some(114)), "BlockingIOError");
        assert_eq!(io_type_name_for(Linux, ErrorKind::Other, Some(115)), "BlockingIOError");
    }

    #[test]
    fn lock_board_lock_uses_local_dir() {
        let d = TempDir::new();
        let home = crate::paths::home_at(d.path(), None, None).unwrap();
        assert!(!home.local_dir.exists());
        assert_eq!(board_lock(&home, || Ok("몸통")).unwrap(), "몸통");
        assert!(home.local_dir.join(BOARD_LOCK_NAME).is_file());
    }

    // ── 덧붙이기 ──

    #[test]
    fn append_creates_and_appends() {
        let d = TempDir::new();
        let p = d.path().join("log.txt");
        append_atomic(&p, "line1\n").unwrap();
        append_atomic(&p, "line2\n").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"line1\nline2\n");
    }

    #[test]
    fn append_keeps_exact_bytes() {
        let d = TempDir::new();
        let attributes = d.path().join(".gitattributes");
        std::fs::write(&attributes, b"*.md text eol=lf\n").unwrap();
        append_atomic(&attributes, "# 블록\n*.json -text\n").unwrap();
        assert_eq!(std::fs::read(&attributes).unwrap(), "*.md text eol=lf\n# 블록\n*.json -text\n".as_bytes());
        let mixed = d.path().join("mixed.txt");
        append_atomic(&mixed, "a\nb\n").unwrap();
        append_atomic(&mixed, "c\r\nd\n").unwrap();
        assert_eq!(std::fs::read(&mixed).unwrap(), b"a\nb\nc\r\nd\n");
    }

    #[cfg(unix)]
    #[test]
    fn append_file_mode_is_default_minus_umask() {
        let d = TempDir::new();
        let fresh = d.path().join("fresh.txt");
        append_atomic(&fresh, "x").unwrap();
        assert_eq!(mode_of(&fresh), DEFAULT_APPEND_MODE & !umask(d.path()));
        let existing = d.path().join("existing.txt");
        std::fs::write(&existing, "a").unwrap();
        set_mode(&existing, 0o600);
        append_atomic(&existing, "b").unwrap();
        assert_eq!(mode_of(&existing), 0o600);
    }

    /// `append_atomic_mode` — 새 파일은 받은 권한(umask 적용)으로 만들고, 있는 파일의 권한은 바꾸지 않는다. 내용은 덧붙인다.
    #[test]
    fn append_atomic_mode_creates_with_the_given_mode_and_keeps_existing() {
        let d = TempDir::new();
        let fresh = d.path().join("fresh.jsonl");
        append_atomic_mode(&fresh, "a\n", 0o600).unwrap();
        append_atomic_mode(&fresh, "b\n", 0o644).unwrap();
        assert_eq!(std::fs::read(&fresh).unwrap(), b"a\nb\n");
        #[cfg(unix)]
        {
            assert_eq!(mode_of(&fresh), 0o600 & !umask(d.path()));
            let existing = d.path().join("existing.jsonl");
            std::fs::write(&existing, "x").unwrap();
            set_mode(&existing, 0o640);
            append_atomic_mode(&existing, "y", 0o600).unwrap();
            assert_eq!(mode_of(&existing), 0o640);
        }
    }

    #[test]
    fn append_short_write_is_an_error() {
        struct Short {
            calls: usize,
        }
        impl Write for Short {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.calls += 1;
                Ok(bytes.len() - 1)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut short = Short { calls: 0 };
        let error = write_once(&mut short, b"abcd", Path::new("/x/log.txt")).unwrap_err();
        assert_eq!(short.calls, 1, "write 는 한 번만 부른다");
        assert!(matches!(error, FsError::ShortWrite { written: 3, expected: 4, .. }), "{error:?}");
        assert_eq!(error.to_string(), format!("덧붙이기가 일부만 쓰였습니다: {} (3/4 바이트)", shown(Path::new("/x/log.txt"))));
        assert_eq!(error.type_name(), "OSError");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn append_write_failure_propagates() {
        let error = append_atomic(Path::new("/dev/full"), "x\n").unwrap_err();
        assert_eq!(error.to_string(), "[Errno 28] No space left on device");
        assert_eq!(error.type_name(), "OSError");
    }

    #[test]
    fn append_missing_parent_is_not_created() {
        let d = TempDir::new();
        let p = d.path().join("nodir/x.md");
        let error = append_atomic(&p, "x").unwrap_err();
        assert_eq!(error.type_name(), "FileNotFoundError");
        #[cfg(target_os = "linux")]
        assert_eq!(error.to_string(), format!("[Errno 2] No such file or directory: {}", quoted(&p)));
        assert!(!d.path().join("nodir").exists());
    }

    // ── 교체 ──

    #[test]
    fn replace_moves_content_and_removes_source() {
        let d = TempDir::new();
        let (src, dst) = (d.path().join("x.json.tmp"), d.path().join("x.json"));
        std::fs::write(&dst, "OLD").unwrap();
        std::fs::write(&src, "NEW").unwrap();
        atomic_replace(&src, &dst).unwrap();
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "NEW");
        assert!(!src.exists());
    }

    #[test]
    fn replace_creates_absent_target() {
        let d = TempDir::new();
        let (src, dst) = (d.path().join("n.tmp"), d.path().join("n"));
        std::fs::write(&src, "NEW").unwrap();
        atomic_replace(&src, &dst).unwrap();
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "NEW");
        assert!(!src.exists());
    }

    #[test]
    fn replace_with_open_reader_keeps_old_view() {
        let d = TempDir::new();
        let (src, dst) = (d.path().join("t.tmp"), d.path().join("t"));
        std::fs::write(&dst, "OLD-CONTENT").unwrap();
        std::fs::write(&src, "NEW-CONTENT").unwrap();
        let mut reader = std::fs::File::open(&dst).unwrap();
        let mut head = [0u8; 3];
        reader.read_exact(&mut head).unwrap();
        atomic_replace(&src, &dst).unwrap();
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        assert_eq!([head.as_slice(), rest.as_slice()].concat(), b"OLD-CONTENT");
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "NEW-CONTENT");
    }

    #[test]
    fn replace_target_is_directory_fails() {
        let d = TempDir::new();
        let (src, dst) = (d.path().join("src.tmp"), d.path().join("tdir"));
        std::fs::write(&src, "NEW").unwrap();
        std::fs::create_dir(&dst).unwrap();
        let error = atomic_replace(&src, &dst).unwrap_err();
        assert_eq!(std::fs::read_to_string(&src).unwrap(), "NEW");
        assert!(dst.is_dir());
        #[cfg(target_os = "linux")]
        {
            assert_eq!(error.type_name(), "IsADirectoryError");
            assert_eq!(error.to_string(), format!("[Errno 21] Is a directory: {} -> {}", quoted(&src), quoted(&dst)));
        }
        #[cfg(windows)]
        {
            assert_eq!(error.type_name(), "AtomicReplaceError");
            assert_eq!(
                error.to_string(),
                format!(
                    "[WinError 5] 원자 교체 실패 — SetFileInformationByHandle(FileRenameInfoEx) WinError 5: {} → {}",
                    shown(&src),
                    shown(&dst)
                )
            );
        }
    }

    #[test]
    fn replace_missing_source_fails() {
        let d = TempDir::new();
        let (src, dst) = (d.path().join("absent.tmp"), d.path().join("absent.json"));
        std::fs::write(&dst, "OLD").unwrap();
        let error = atomic_replace(&src, &dst).unwrap_err();
        assert_eq!(error.type_name(), "FileNotFoundError");
        #[cfg(target_os = "linux")]
        assert_eq!(
            error.to_string(),
            format!("[Errno 2] No such file or directory: {} -> {}", quoted(&src), quoted(&dst))
        );
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "OLD");
    }

    #[test]
    fn replace_failure_text_matches_python() {
        let busy = FsError::Replace { src: r"C:\w\a.json.tmp".into(), dst: r"C:\w\a.json".into(), code: 32 };
        assert_eq!(
            busy.to_string(),
            r"[WinError 32] 원자 교체 실패 — SetFileInformationByHandle(FileRenameInfoEx) WinError 32: C:\w\a.json.tmp → C:\w\a.json"
        );
        assert_eq!(busy.type_name(), "AtomicReplaceError");
        let unsupported = FsError::Replace { src: r"C:\a.tmp".into(), dst: r"C:\a".into(), code: 87 };
        assert_eq!(
            unsupported.to_string(),
            "[WinError 87] 원자 교체 실패 — SetFileInformationByHandle(FileRenameInfoEx) WinError 87: C:\\a.tmp → C:\\a (POSIX 의미 rename 미지원 환경 — Windows 10 1709 미만 또는 그 의미를 모르는 파일시스템). `os.replace` 로 내려앉지 않는다: 그 수단은 열린 리더가 있으면 WinError 5 로 막혀 락-free 읽기 보장을 내지 못한다"
        );
        let engine = EngineError::from(unsupported);
        assert_eq!(engine.kind, "AtomicReplaceError");
    }

    #[test]
    fn replace_verbatim_forms() {
        let wide = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
        let verbatim = |text: &str| String::from_utf16(&to_verbatim(&wide(text))).unwrap();
        assert_eq!(verbatim(r"C:\w\a.json"), r"\\?\C:\w\a.json");
        assert_eq!(verbatim(r"\\server\share\a"), r"\\?\UNC\server\share\a");
        assert_eq!(verbatim(r"\\?\C:\w\a"), r"\\?\C:\w\a");
        assert_eq!(verbatim(r"\\?\UNC\server\share\a"), r"\\?\UNC\server\share\a");
        assert_eq!(verbatim(r"\\.\C:\w\a"), r"\\.\C:\w\a");
        // 짝 없는 대리 문자도 잃지 않는다.
        let lone = [u16::from(b'C'), u16::from(b':'), u16::from(b'\\'), 0xD800];
        assert_eq!(&to_verbatim(&lone)[4..], &lone);
    }

    #[cfg(windows)]
    fn share_read_write_only() -> std::fs::OpenOptions {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).share_mode(FILE_SHARE_READ_WRITE);
        options
    }

    #[cfg(windows)]
    #[test]
    fn replace_win_reader_without_share_delete_fails() {
        let d = TempDir::new();
        let (src, dst) = (d.path().join("t.tmp"), d.path().join("t"));
        std::fs::write(&dst, "OLD").unwrap();
        std::fs::write(&src, "NEW").unwrap();
        let reader = share_read_write_only().open(&dst).unwrap();
        let error = atomic_replace(&src, &dst).unwrap_err();
        assert!(matches!(error, FsError::Replace { code: 32, .. }), "{error:?}");
        assert_eq!(
            error.to_string(),
            format!(
                "[WinError 32] 원자 교체 실패 — SetFileInformationByHandle(FileRenameInfoEx) WinError 32: {} → {}",
                shown(&src),
                shown(&dst)
            )
        );
        assert_eq!(error.type_name(), "AtomicReplaceError");
        drop(reader);
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "OLD");
    }

    #[cfg(windows)]
    #[test]
    fn replace_win_source_held_open() {
        let d = TempDir::new();
        let (src, dst) = (d.path().join("s.tmp"), d.path().join("s"));
        std::fs::write(&src, "NEW").unwrap();
        let holder = std::fs::File::open(&src).unwrap();
        atomic_replace(&src, &dst).unwrap();
        drop(holder);
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "NEW");
    }

    #[cfg(windows)]
    #[test]
    fn replace_win_target_forms() {
        const LONG_TARGET_CHARS: usize = 300;
        let d = TempDir::new();
        let base = plain(d.path());
        let mut deep = base.clone();
        while shown(&deep).chars().count() < LONG_TARGET_CHARS {
            deep.push("abcdefghijklmnopqrstuvwxyz0123456789");
        }
        std::fs::create_dir_all(&deep).unwrap();
        let long_target = deep.join("long-target.json");
        assert!(shown(&long_target).chars().count() > LONG_TARGET_CHARS);
        let src = base.join("long.tmp");
        std::fs::write(&src, "LONG").unwrap();
        atomic_replace(&src, &long_target).unwrap();
        assert_eq!(std::fs::read_to_string(&long_target).unwrap(), "LONG");
        std::fs::create_dir(base.join("sub")).unwrap();
        let slashed = PathBuf::from(format!("{}/sub/slashed.json", shown(&base)));
        let src = base.join("slash.tmp");
        std::fs::write(&src, "SLASH").unwrap();
        atomic_replace(&src, &slashed).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("sub").join("slashed.json")).unwrap(), "SLASH");
    }

    #[cfg(all(windows, target_pointer_width = "64"))]
    #[test]
    fn replace_win_struct_layout() {
        assert_eq!(std::mem::size_of::<win::FileRenameInfo>(), 24);
        assert_eq!(std::mem::offset_of!(win::FileRenameInfo, root_directory), 8);
        assert_eq!(std::mem::offset_of!(win::FileRenameInfo, file_name_length), 16);
        assert_eq!(std::mem::offset_of!(win::FileRenameInfo, file_name), 20);
    }

    // ── 원자 쓰기 ──

    #[test]
    fn write_atomic_replaces_and_leaves_no_temp() {
        let d = TempDir::new();
        let p = d.path().join("T-1-x.md");
        let temp = d.path().join("T-1-x.md.tmp");
        std::fs::write(&p, "OLD").unwrap();
        std::fs::write(&temp, "남은 임시 파일의 다른 내용").unwrap();
        write_atomic(&p, "NEW\r\n".as_bytes()).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"NEW\r\n");
        assert!(!temp.exists());
    }

    /// T-1163 링크 시험의 자리 — 홈 폴더, 홈 밖 폴더, 홈 밖 파일(내용 `keep`), 옛 내용의 기록 파일.
    struct LinkPlaces {
        _dir: TempDir,
        home: PathBuf,
        outside: PathBuf,
        victim: PathBuf,
    }

    impl LinkPlaces {
        fn new() -> LinkPlaces {
            let dir = TempDir::new();
            let home = dir.path().join("home");
            let outside = dir.path().join("outside");
            std::fs::create_dir(&home).unwrap();
            std::fs::create_dir(&outside).unwrap();
            let victim = outside.join("victim.txt");
            std::fs::write(&victim, "keep").unwrap();
            LinkPlaces { _dir: dir, home, outside, victim }
        }

        /// 링크가 가리킬 셋 — 홈 밖 파일, 없는 홈 밖 파일(끊긴 링크), 빈 홈 밖 폴더.
        fn targets(&self) -> [(&'static str, PathBuf); 3] {
            let folder = self.outside.join("folder");
            std::fs::create_dir_all(&folder).unwrap();
            [("파일", self.victim.clone()), ("끊긴 링크", self.outside.join("made.txt")), ("폴더", folder)]
        }

        /// 홈 밖이 그대로다 — 홈 밖 파일 내용, 끊긴 링크 너머에 생긴 것 없음, 폴더 비어 있음.
        fn assert_outside_untouched(&self, case: &str) {
            assert_eq!(std::fs::read_to_string(&self.victim).unwrap(), "keep", "{case}");
            assert!(!self.outside.join("made.txt").exists(), "{case}");
            assert_eq!(std::fs::read_dir(self.outside.join("folder")).unwrap().count(), 0, "{case}");
        }
    }

    #[cfg(unix)]
    fn place_link(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    /// 링크를 지운다(링크 너머는 건드리지 않는다).
    #[cfg(unix)]
    fn remove_link(link: &Path) {
        std::fs::remove_file(link).unwrap();
    }

    /// T-1163 — `write_atomic` 은 임시 자리(`<이름>.tmp`)의 링크(홈 밖 파일, 끊긴 링크, 홈 밖 폴더)를 따라가지 않는다. 결과는 OS 오류
    /// (`[Errno 40]`)이고 홈 밖은 그대로, 기록 파일은 옛 내용, 임시 자리는 여전히 링크다. `write_json_atomic` 도 같은 길이다.
    #[cfg(unix)]
    #[test]
    fn write_atomic_refuses_links_at_the_temp_place() {
        let places = LinkPlaces::new();
        let record = places.home.join("state.json");
        let temp = places.home.join("state.json.tmp");
        std::fs::write(&record, "OLD").unwrap();
        for (case, target) in places.targets() {
            place_link(&target, &temp);
            let error = write_atomic(&record, b"NEW").unwrap_err();
            assert!(error.to_string().starts_with("[Errno 40] "), "{case}: {error}");
            let json = write_json_atomic(&record, &pm_pycompat::pyjson::JValue::Int(1)).unwrap_err();
            assert!(json.to_string().starts_with("[Errno 40] "), "{case}: {json}");
            places.assert_outside_untouched(case);
            assert_eq!(std::fs::read_to_string(&record).unwrap(), "OLD", "{case}");
            assert!(temp.symlink_metadata().unwrap().file_type().is_symlink(), "{case}");
            remove_link(&temp);
        }
    }

    /// T-1163 — `exclusive_file_lock` 과 `exclusive_file_lock_interruptible` 은 잠금 자리의 링크를 따라가지 않는다. 몸통이 돌지 않고, 홈
    /// 밖은 그대로, 링크는 남는다.
    #[cfg(unix)]
    #[test]
    fn file_locks_refuse_links_at_the_lock_place() {
        let places = LinkPlaces::new();
        let lock = places.home.join("board.lock");
        for (case, target) in places.targets() {
            place_link(&target, &lock);
            let ran = std::cell::Cell::new(false);
            let blocking = exclusive_file_lock(&lock, DEFAULT_LOCK_MODE, || {
                ran.set(true);
                Ok(())
            });
            let Err(PmError::Engine(error)) = blocking else { panic!("{case}: 엔진 오류가 아니다: {blocking:?}") };
            assert!(error.detail.starts_with("[Errno 40] "), "{case}: {error:?}");
            let interruptible = exclusive_file_lock_interruptible(&lock, DEFAULT_LOCK_MODE, std::time::Duration::from_millis(1), &|| false, || {
                ran.set(true);
                Ok(())
            });
            let Err(PmError::Engine(error)) = interruptible else { panic!("{case}: 엔진 오류가 아니다: {interruptible:?}") };
            assert!(error.detail.starts_with("[Errno 40] "), "{case}: {error:?}");
            assert!(!ran.get(), "{case}: 몸통이 돌았다");
            places.assert_outside_untouched(case);
            assert!(lock.symlink_metadata().unwrap().file_type().is_symlink(), "{case}");
            remove_link(&lock);
        }
    }

    /// T-1163(PM 확인 T3-3) — `append_atomic`·`append_atomic_mode` 는 대상 자리의 링크를 따라가 홈 밖 파일에 덧붙이거나 만들지 않는다.
    #[cfg(unix)]
    #[test]
    fn append_refuses_a_link_at_the_target() {
        let places = LinkPlaces::new();
        let log = places.home.join("log.md");
        for (case, target) in places.targets() {
            place_link(&target, &log);
            let error = append_atomic(&log, "덧붙임\n").unwrap_err();
            assert!(error.to_string().starts_with("[Errno 40] "), "{case}: {error}");
            let error = append_atomic_mode(&log, "덧붙임\n", DEFAULT_LOCK_MODE).unwrap_err();
            assert!(error.to_string().starts_with("[Errno 40] "), "{case}: {error}");
            places.assert_outside_untouched(case);
            assert!(log.symlink_metadata().unwrap().file_type().is_symlink(), "{case}");
            remove_link(&log);
        }
    }

    /// T-1163 — Windows 의 심볼릭 링크(`symlink_file`·`symlink_dir`)가 임시 자리·잠금 자리·덧붙이는 대상에 있으면 681 로 끝나고 홈 밖은
    /// 그대로다. 링크를 만들려면 개발자 모드나 관리자 권한이 있어야 한다(만들기 실패는 시험 실패다).
    #[cfg(windows)]
    #[test]
    fn windows_temp_and_lock_places_refuse_symlinks() {
        let places = LinkPlaces::new();
        let record = places.home.join("state.json");
        std::fs::write(&record, "OLD").unwrap();
        let temp = places.home.join("state.json.tmp");
        let lock = places.home.join("board.lock");
        let log = places.home.join("log.md");
        for (case, target) in places.targets() {
            let link = |at: &Path| {
                if case == "폴더" {
                    std::os::windows::fs::symlink_dir(&target, at).unwrap();
                } else {
                    std::os::windows::fs::symlink_file(&target, at).unwrap();
                }
            };
            let unlink = |at: &Path| if case == "폴더" { std::fs::remove_dir(at).unwrap() } else { std::fs::remove_file(at).unwrap() };
            for at in [&temp, &lock, &log] {
                link(at.as_path());
            }
            let written = write_atomic(&record, b"NEW").unwrap_err();
            assert!(written.to_string().starts_with("[WinError 681] "), "{case}: {written}");
            let ran = std::cell::Cell::new(false);
            let locked = exclusive_file_lock(&lock, DEFAULT_LOCK_MODE, || {
                ran.set(true);
                Ok(())
            });
            let Err(PmError::Engine(error)) = locked else { panic!("{case}: 엔진 오류가 아니다: {locked:?}") };
            assert!(error.detail.starts_with("[WinError 681] "), "{case}: {error:?}");
            assert!(!ran.get(), "{case}: 몸통이 돌았다");
            let appended = append_atomic(&log, "x").unwrap_err();
            assert!(appended.to_string().starts_with("[WinError 681] "), "{case}: {appended}");
            places.assert_outside_untouched(case);
            assert_eq!(std::fs::read_to_string(&record).unwrap(), "OLD", "{case}");
            for at in [&temp, &lock, &log] {
                assert!(at.symlink_metadata().unwrap().file_type().is_symlink(), "{case}");
                unlink(at.as_path());
            }
        }
    }

    /// 새 시험(R7-06) — 훅 쓰기는 임시 이름이 고정이 아니고(남의 `<이름>.tmp` 를 건드리지 않음), Unix 는 umask 와 상관없이 0755 이고,
    /// 실패 뒤 임시 파일을 남기지 않는다.
    #[test]
    fn write_hook_atomic_uses_unique_temp_names_and_exec_mode() {
        let d = TempDir::new();
        let hook = d.path().join("pre-push");
        let fixed_temp = d.path().join("pre-push.tmp");
        std::fs::write(&fixed_temp, "남의 임시 파일").unwrap();
        std::fs::write(&hook, "OLD").unwrap();
        write_hook_atomic(&hook, b"#!/bin/sh\nexit 0\n").unwrap();
        write_hook_atomic(&hook, b"#!/bin/sh\nexit 1\n").unwrap();
        assert_eq!(std::fs::read(&hook).unwrap(), b"#!/bin/sh\nexit 1\n");
        assert_eq!(std::fs::read_to_string(&fixed_temp).unwrap(), "남의 임시 파일");
        let mut names = listed_names(d.path()).unwrap();
        names.sort();
        assert_eq!(names, ["pre-push", "pre-push.tmp"]);
        let first = hook_temp_path(&hook);
        let second = hook_temp_path(&hook);
        assert_ne!(first, second);
        let shown = first.file_name().unwrap().to_string_lossy().into_owned();
        assert!(shown.starts_with(&format!(".pre-push.{}.", std::process::id())) && shown.ends_with(".tmp"), "{shown}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&hook).unwrap().permissions().mode() & 0o777, 0o755);
        }
        // 대상이 폴더면 교체가 실패하고 임시 파일이 남지 않는다.
        let folder = d.path().join("adir");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("inside"), "x").unwrap();
        assert!(write_hook_atomic(&folder, b"x").is_err());
        let mut names = listed_names(d.path()).unwrap();
        names.sort();
        assert_eq!(names, ["adir", "pre-push", "pre-push.tmp"]);
        // 부모 폴더가 없으면 만들지 않고 실패한다.
        assert!(write_hook_atomic(&d.path().join("none").join("pre-push"), b"x").is_err());
        assert!(!d.path().join("none").exists());
    }

    #[test]
    fn write_atomic_replace_failure_removes_temp() {
        let d = TempDir::new();
        let p = d.path().join("adir");
        std::fs::create_dir(&p).unwrap();
        std::fs::write(p.join("inside"), "x").unwrap();
        let error = write_atomic(&p, b"NEW").unwrap_err();
        #[cfg(target_os = "linux")]
        assert_eq!(error.type_name(), "IsADirectoryError");
        #[cfg(windows)]
        assert_eq!(error.type_name(), "AtomicReplaceError");
        assert!(!d.path().join("adir.tmp").exists(), "실패 뒤 임시 파일이 남지 않는다");
        assert_eq!(std::fs::read_to_string(p.join("inside")).unwrap(), "x");
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_unwritable_dir_fails_without_temp() {
        let d = TempDir::new();
        let dir = d.path().join("ro");
        std::fs::create_dir(&dir).unwrap();
        let p = dir.join("x.md");
        std::fs::write(&p, "OLD").unwrap();
        set_mode(&dir, 0o555);
        let error = write_atomic(&p, b"NEW").unwrap_err();
        let temp = dir.join("x.md.tmp");
        let temp_exists = temp.exists();
        let content = std::fs::read_to_string(&p).unwrap();
        set_mode(&dir, 0o755);
        assert_eq!(error.type_name(), "PermissionError");
        assert_eq!(error.to_string(), format!("[Errno 13] Permission denied: {}", quoted(&temp)));
        assert_eq!(content, "OLD");
        assert!(!temp_exists);
    }

    #[cfg(windows)]
    #[test]
    fn write_atomic_win_locked_target_keeps_old_content() {
        let d = TempDir::new();
        let p = d.path().join("locked.md");
        std::fs::write(&p, "OLD").unwrap();
        let reader = share_read_write_only().open(&p).unwrap();
        let error = write_atomic(&p, b"NEW").unwrap_err();
        assert!(matches!(error, FsError::Replace { code: 32, .. }), "{error:?}");
        assert!(!d.path().join("locked.md.tmp").exists());
        drop(reader);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "OLD");
    }

    /// 쓰기 금지 폴더에 미리 있던 임시 파일: 줄여 쓰기는 되지만 교체와 지우기가 모두 실패한다.
    #[cfg(target_os = "linux")]
    #[test]
    fn write_atomic_cleanup_failure_is_reported() {
        let d = TempDir::new();
        let dir = d.path().join("ro");
        std::fs::create_dir(&dir).unwrap();
        let p = dir.join("x.md");
        let temp = dir.join("x.md.tmp");
        std::fs::write(&p, "OLD").unwrap();
        std::fs::write(&temp, "STALE").unwrap();
        set_mode(&dir, 0o555);
        let error = write_atomic(&p, b"NEW").unwrap_err();
        let content = std::fs::read_to_string(&p).unwrap();
        set_mode(&dir, 0o755);
        assert!(matches!(error, FsError::TempLeft { .. }), "{error:?}");
        assert_eq!(error.type_name(), "PermissionError");
        assert_eq!(error.to_string(), format!("[Errno 13] Permission denied: {} -> {}", quoted(&temp), quoted(&p)));
        let engine = EngineError::from(error);
        assert_eq!(
            engine.causes,
            [format!(
                "임시 파일을 지우지 못했습니다: {} (PermissionError: [Errno 13] Permission denied: {})",
                shown(&temp),
                quoted(&temp)
            )]
        );
        assert_eq!(content, "OLD");
    }

    // ── 강제 지우기 ──

    #[test]
    fn unlink_missing_follows_missing_ok() {
        let d = TempDir::new();
        let p = d.path().join("missing");
        force_unlink(&p, true).unwrap();
        let error = force_unlink(&p, false).unwrap_err();
        assert_eq!(error.type_name(), "FileNotFoundError");
        #[cfg(target_os = "linux")]
        assert_eq!(error.to_string(), format!("[Errno 2] No such file or directory: {}", quoted(&p)));
    }

    #[test]
    fn unlink_removes_readonly_file() {
        let d = TempDir::new();
        let p = d.path().join("ro.txt");
        std::fs::write(&p, "x").unwrap();
        let mut permissions = std::fs::metadata(&p).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&p, permissions).unwrap();
        force_unlink(&p, false).unwrap();
        assert!(!p.exists());
    }

    #[cfg(unix)]
    #[test]
    fn unlink_removes_in_readonly_dir() {
        let d = TempDir::new();
        let dir = d.path().join("ro");
        std::fs::create_dir(&dir).unwrap();
        let p = dir.join("f.txt");
        std::fs::write(&p, "x").unwrap();
        set_mode(&p, 0o444);
        set_mode(&dir, 0o555);
        let plain_failure = std::fs::remove_file(&p);
        let result = force_unlink(&p, false);
        let dir_mode = mode_of(&dir);
        set_mode(&dir, 0o755);
        assert_eq!(plain_failure.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied, "전제: 그냥 지우기는 실패");
        result.unwrap();
        assert!(!p.exists());
        assert_eq!(dir_mode & 0o200, 0o200);
    }

    #[test]
    fn unlink_directory_fails_after_retries() {
        let d = TempDir::new();
        let p = d.path().join("adir");
        std::fs::create_dir(&p).unwrap();
        let start = Instant::now();
        let error = force_unlink(&p, false).unwrap_err();
        let elapsed = start.elapsed();
        assert!(elapsed >= FORCE_DELETE_RETRY_WAIT * (FORCE_DELETE_RETRIES - 1), "{elapsed:?}");
        assert!(matches!(error, FsError::Cleanup { attempts: 3, .. }), "{error:?}");
        assert_eq!(error.type_name(), "OSError");
        #[cfg(target_os = "linux")]
        assert_eq!(
            error.to_string(),
            format!(
                "파일 정리 실패 — 3회 시도 후에도 남아 있습니다: {} (IsADirectoryError: [Errno 21] Is a directory: {})",
                shown(&p),
                quoted(&p)
            )
        );
        assert!(p.is_dir());
    }

    #[cfg(windows)]
    #[test]
    fn unlink_win_held_without_share_delete_fails() {
        let d = TempDir::new();
        let p = d.path().join("held.txt");
        std::fs::write(&p, "x").unwrap();
        let reader = share_read_write_only().open(&p).unwrap();
        let error = force_unlink(&p, false).unwrap_err();
        match &error {
            FsError::Cleanup { last, .. } => match last.as_ref() {
                FsError::Io { error, .. } => assert_eq!(error.raw_os_error(), Some(32)),
                other => panic!("마지막 오류가 OS 오류가 아니다: {other:?}"),
            },
            other => panic!("Cleanup 이 아니다: {other:?}"),
        }
        assert!(p.exists());
        drop(reader);
    }

    #[cfg(windows)]
    #[test]
    fn unlink_win_held_by_default_reader_succeeds() {
        let d = TempDir::new();
        let p = d.path().join("shared.txt");
        std::fs::write(&p, "x").unwrap();
        let reader = std::fs::File::open(&p).unwrap();
        force_unlink(&p, false).unwrap();
        assert!(!p.exists());
        drop(reader);
    }

    /// 탐색 권한 없는 폴더 아래 파일: 지우기와 권한 풀기(부모·대상 읽기)가 모두 실패한다.
    #[cfg(target_os = "linux")]
    #[test]
    fn unlink_clear_failures_become_causes() {
        let d = TempDir::new();
        let closed = d.path().join("closed");
        let inner = closed.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let p = inner.join("f.txt");
        std::fs::write(&p, "x").unwrap();
        set_mode(&closed, 0o600);
        let error = force_unlink(&p, false).unwrap_err();
        set_mode(&closed, 0o755);
        assert!(matches!(error, FsError::Cleanup { .. }), "{error:?}");
        assert!(p.exists(), "지우지 못한 파일은 남는다");
        let engine = EngineError::from(error);
        for target in [&inner, &p] {
            let line = format!("PermissionError: [Errno 13] Permission denied: {}", quoted(target));
            assert!(engine.causes.contains(&line), "{line} / {:?}", engine.causes);
        }
        assert_eq!(engine.causes.len(), 2, "마지막 시도의 권한 풀기 실패만 싣는다: {:?}", engine.causes);
    }

    // ── 읽기 ──

    #[test]
    fn read_newline_modes_match_python() {
        let d = TempDir::new();
        let p = d.path().join("n.txt");
        let cases: [(&[u8], &str, &str); 5] = [
            (b"a\nb", "a\nb", "a\nb"),
            (b"a\r\nb", "a\nb", "a\r\nb"),
            (b"a\rb", "a\nb", "a\rb"),
            (b"a\r\n\r\nb\r", "a\n\nb\n", "a\r\n\r\nb\r"),
            (b"", "", ""),
        ];
        for (bytes, universal, kept) in cases {
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(read_text(&p).unwrap(), universal, "{bytes:?}");
            assert_eq!(read_text_keep_newlines(&p).unwrap(), kept, "{bytes:?}");
        }
    }

    #[test]
    fn read_utf8_and_decode_error() {
        let d = TempDir::new();
        let p = d.path().join("u.txt");
        std::fs::write(&p, "한글\n").unwrap();
        assert_eq!(read_text(&p).unwrap(), "한글\n");
        std::fs::write(&p, b"ok \xff\xfe tail\n").unwrap();
        let error = read_text(&p).unwrap_err();
        assert_eq!(error.type_name(), "UnicodeDecodeError");
        assert_eq!(error.to_string(), "'utf-8' codec can't decode byte 0xff in position 3: invalid start byte");
    }

    #[test]
    fn read_lossy_matches_python_replace() {
        let d = TempDir::new();
        let p = d.path().join("l.txt");
        // (바이트, Python `decode("utf-8", "replace")` 의 코드 포인트)
        let cases: [(&[u8], &[u32]); 13] = [
            (b"\x6f\x6b\xff\xfe", &[0x6f, 0x6b, 0xfffd, 0xfffd]),
            (b"\xe2\x28\xa1", &[0xfffd, 0x28, 0xfffd]),
            (b"\xe2\x82", &[0xfffd]),
            (b"\xf0\x9f\x98", &[0xfffd]),
            (b"\xf0\x9f\x98\x00", &[0xfffd, 0x0]),
            (b"\xc0\xaf", &[0xfffd, 0xfffd]),
            (b"\x61\xe2\x82\x61\x62", &[0x61, 0xfffd, 0x61, 0x62]),
            (b"\xed\xa0\x80", &[0xfffd, 0xfffd, 0xfffd]),
            (b"\xf4\x90\x80\x80", &[0xfffd, 0xfffd, 0xfffd, 0xfffd]),
            (b"\x80", &[0xfffd]),
            (b"\xff\x41", &[0xfffd, 0x41]),
            (b"\xe0\xa0", &[0xfffd]),
            (b"\xf0", &[0xfffd]),
        ];
        for (bytes, points) in cases {
            std::fs::write(&p, bytes).unwrap();
            let got: Vec<u32> = read_text_lossy(&p).unwrap().chars().map(u32::from).collect();
            assert_eq!(got, points, "{bytes:?}");
        }
        std::fs::write(&p, b"a\r\nb\xff\rc").unwrap();
        assert_eq!(read_text_lossy(&p).unwrap(), "a\nb\u{fffd}\nc");
    }

    #[test]
    fn read_bytes_exact() {
        let d = TempDir::new();
        let p = d.path().join("b.bin");
        let bytes = b"a\x00b\xff\r\nc".to_vec();
        std::fs::write(&p, &bytes).unwrap();
        assert_eq!(read_bytes(&p).unwrap(), bytes);
    }

    #[test]
    fn read_missing_file_text() {
        let d = TempDir::new();
        let p = d.path().join("missing.md");
        for error in [read_text(&p).unwrap_err(), read_bytes(&p).unwrap_err(), read_text_lossy(&p).unwrap_err()] {
            assert_eq!(error.type_name(), "FileNotFoundError");
            #[cfg(target_os = "linux")]
            assert_eq!(error.to_string(), format!("[Errno 2] No such file or directory: {}", quoted(&p)));
        }
    }

    /// `write_json_atomic` — `json.dumps` 기본 꼴(측정 `reg.bytes`). D5: 교체가 실패하면(대상이 폴더) 오류이고 `<이름>.tmp` 가 남지
    /// 않는다(Python 은 남긴다, 측정 `reg.write_onto_dir.left`).
    #[test]
    fn write_json_atomic_leaves_no_temp_on_failure() {
        use pm_pycompat::pyjson::JValue;
        let d = TempDir::new();
        let flag = d.path().join("regression.json");
        let record = JValue::Obj(vec![("cmd".into(), JValue::Str("한 \x7f".into())), ("rc".into(), JValue::Int(0))]);
        write_json_atomic(&flag, &record).unwrap();
        assert_eq!(std::fs::read_to_string(&flag).unwrap(), r#"{"cmd": "\ud55c \u007f", "rc": 0}"#);
        let blocked = d.path().join("regression-x.json");
        std::fs::create_dir(&blocked).unwrap();
        std::fs::write(blocked.join("keep"), "k").unwrap();
        let error = write_json_atomic(&blocked, &record).unwrap_err();
        assert!(matches!(error.type_name(), "IsADirectoryError" | "PermissionError" | "AtomicReplaceError" | "OSError"), "{}", error.type_name());
        let mut names: Vec<String> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["regression-x.json", "regression.json"]);
    }
}

// ── 설정 잠금 (Python `fs.conf_lock_path`·`local_conf_write_lock`) ─────────

/// 설정 잠금 파일 이름. 자리는 `conf_lock_path` 가 대상 conf 에서 정한다.
pub const LOCAL_CONF_LOCK_NAME: &str = "local-conf.lock";
/// 설정 잠금 파일을 두는 폴더(대상 conf 의 부모 아래).
const LOCAL_CONF_LOCK_DIR: &str = ".local";

/// `conf_lock_path(conf)` — `<conf 의 부모>/.local/local-conf.lock`(남의 트리 conf 도 같은 규칙).
pub fn conf_lock_path(conf_path: &Path) -> PathBuf {
    conf_path.parent().unwrap_or(conf_path).join(LOCAL_CONF_LOCK_DIR).join(LOCAL_CONF_LOCK_NAME)
}

/// `local_conf_write_lock(conf)` — 그 conf 를 읽고 쓰는 구간의 배타 잠금. 잠금 순서는 보드 잠금 → 설정 잠금 하나뿐이다:
/// 보드 잠금 안에서 잡을 수 있고(board init), 이 잠금 안에서 보드 잠금·대여 잠금을 잡지 않는다.
pub fn local_conf_write_lock<T>(conf_path: &Path, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
    exclusive_file_lock(&conf_lock_path(conf_path), DEFAULT_LOCK_MODE, body)
}

// ── 트리 지우기 (Python `fs.force_rmtree`) ──────────────────────────────

/// `Cleanup` 글의 대상 이름(트리, 파일).
const CLEANUP_TREE_WORD: &str = "디렉토리";
const CLEANUP_FILE_WORD: &str = "파일";
/// 링크 뿌리를 지우지 않을 때의 글(Python `shutil.rmtree` 의 `OSError`).
const SYMLINK_ROOT_TEXT: &str = "Cannot call rmtree on a symbolic link";

/// `force_rmtree(path)` — 트리를 지우거나 `FORCE_DELETE_RETRIES` 회 시도 뒤 `Cleanup { tree: true }` 다. 없음은 성공이다.
///
/// 시도마다 뿌리를 `symlink_metadata` 로 본다. 없음(`NotFound`·`NotADirectory`)은 성공, 그 밖의 실패는 바로 OS 오류다(Python 은
/// 어떤 실패든 성공으로 끝낸다). 링크(Windows 정션 포함) 뿌리는 지우지 않는다. 폴더면 std `remove_dir_all` 한 번이다(unix 는
/// 폴더 기술자 기준으로 링크를 따라가지 않고, Windows 는 읽기 전용 속성을 무시하고 지운다). 실패하면 unix 는 다음 시도 전에
/// 뿌리와 그 부모, 트리 안 폴더의 사용자 쓰기·탐색 권한을 푼다. 부모 폴더 기술자 기준 지우기는 `force_rmtree_at`(Unix)이다.
pub fn force_rmtree(path: &Path) -> Result<(), FsError> {
    force_rmtree_with(path, &mut |target| std::fs::remove_dir_all(target))
}

/// 한 시도의 실패와 그 시도의 권한 풀기 실패.
type TreeAttemptFailure = (FsError, Vec<FsError>);

/// `remove` 는 시험이 실패를 넣는 자리다(실제는 std `remove_dir_all`). 폴더 뿌리의 시도마다 한 번 부른다.
fn force_rmtree_with(path: &Path, remove: &mut dyn FnMut(&Path) -> std::io::Result<()>) -> Result<(), FsError> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if is_absent(&error) => return Ok(()),
            Err(error) => return Err(FsError::io(error, path)),
        };
        let outcome = if metadata.file_type().is_symlink() {
            Err((FsError::io_without_path(std::io::Error::other(SYMLINK_ROOT_TEXT)), Vec::new()))
        } else if metadata.is_dir() {
            remove_tree_once(path, remove)
        } else {
            match std::fs::read_dir(path) {
                Err(error) => Err((FsError::io(error, path), Vec::new())),
                // 판정 뒤 폴더로 바뀌었다 — 폴더로 지운다.
                Ok(_) => remove_tree_once(path, remove),
            }
        };
        let (last, clear_failures) = match outcome {
            Ok(()) => return Ok(()),
            Err(failure) => failure,
        };
        if attempt >= FORCE_DELETE_RETRIES {
            return Err(FsError::Cleanup {
                path: crate::paths::display(path),
                tree: true,
                attempts: FORCE_DELETE_RETRIES,
                last: Box::new(last),
                clear_failures,
            });
        }
        std::thread::sleep(FORCE_DELETE_RETRY_WAIT);
    }
}

/// 폴더 뿌리를 한 번 지운다. 지우는 도중의 `NotFound`(경쟁 삭제)는 성공이다.
fn remove_tree_once(path: &Path, remove: &mut dyn FnMut(&Path) -> std::io::Result<()>) -> Result<(), TreeAttemptFailure> {
    match remove(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err((FsError::io_without_path(error), clear_tree_blocks(path))),
    }
}

/// 트리 안 모든 폴더(링크는 따라가지 않음)와 뿌리·그 부모에 `clear_delete_block` 을 부르고 실패를 모은다.
#[cfg(unix)]
fn clear_tree_blocks(root: &Path) -> Vec<FsError> {
    let mut failures = clear_delete_block(root);
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                failures.push(FsError::io(error, &dir));
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    failures.push(FsError::io(error, &dir));
                    continue;
                }
            };
            let child = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    failures.extend(clear_delete_block(&child));
                    pending.push(child);
                }
                Ok(_) => {}
                Err(error) => failures.push(FsError::io(error, &child)),
            }
        }
    }
    failures
}

/// Windows 는 std `remove_dir_all` 이 읽기 전용 속성을 무시하고 지우므로 풀 권한이 없다.
#[cfg(not(unix))]
fn clear_tree_blocks(_root: &Path) -> Vec<FsError> {
    Vec::new()
}

// ── 부모 폴더 기술자 기준 지우기 (R4-06, Python `force_rmtree(dir_fd=)`·`_last_component_at_parent_fd`) ─────

/// 사용자 읽기·쓰기(폴더는 탐색도) 권한 비트.
#[cfg(unix)]
const OWNER_READ_WRITE_BITS: u32 = 0o600;
#[cfg(unix)]
const OWNER_SEARCH_BIT: u32 = 0o100;

/// 권한 때문에 막힌 지우기·열기인가(그 항목의 권한을 풀고 한 번 다시 한다).
#[cfg(unix)]
fn permission_blocked(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(code) if code == crate::unix_sys::EACCES || code == crate::unix_sys::EPERM)
}

/// `dir` 안 `name`(링크가 아닐 때)과 `dir` 자신(`.`)에 사용자 읽기·쓰기·탐색을 더한다. 실패는 모아 돌려준다(Python
/// `_clear_delete_block(name, dir_fd=)`). 링크에는 권한을 바꾸지 않는다.
#[cfg(unix)]
fn clear_block_at(dir: &std::os::fd::OwnedFd, name: &std::ffi::OsStr, shown: &Path) -> Vec<FsError> {
    let mut failures = Vec::new();
    for target in [std::ffi::OsStr::new("."), name] {
        let entry = match crate::unix_sys::stat_at_nofollow(dir, target) {
            Ok(entry) => entry,
            Err(error) => {
                failures.push(FsError::io(error, &shown.join(target)));
                continue;
            }
        };
        if entry.is_symlink() {
            continue;
        }
        let mut mode = entry.permissions() | OWNER_READ_WRITE_BITS;
        if entry.is_dir() {
            mode |= OWNER_SEARCH_BIT;
        }
        if let Err(error) = crate::unix_sys::chmod_at_nofollow(dir, target, mode) {
            failures.push(FsError::io(error, &shown.join(target)));
        }
    }
    failures
}

/// `action` 을 한 번 하고, 권한 때문에 막히면 그 항목의 권한을 풀고 한 번만 다시 한다.
#[cfg(unix)]
fn with_unblock<T>(
    dir: &std::os::fd::OwnedFd,
    name: &std::ffi::OsStr,
    shown: &Path,
    clear_failures: &mut Vec<FsError>,
    mut action: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    match action() {
        Err(error) if permission_blocked(&error) => {
            clear_failures.extend(clear_block_at(dir, name, shown));
            action()
        }
        other => other,
    }
}

/// `parent` 안 폴더 `name` 의 트리를 지운다. 성분마다 `O_NOFOLLOW` 로 한 단계씩 열고, 안의 링크는 링크 자신을 지운다. 지우는
/// 도중 없어진 항목은 성공이다.
#[cfg(unix)]
fn remove_tree_at(parent: &std::os::fd::OwnedFd, name: &std::ffi::OsStr, shown: &Path, clear_failures: &mut Vec<FsError>)
    -> std::io::Result<()> {
    use crate::unix_sys::{open_dir_at, read_dir_names, stat_at_nofollow, unlink_at, ENOENT};
    let absent = |error: &std::io::Error| error.raw_os_error() == Some(ENOENT);
    let dir = match with_unblock(parent, name, shown, clear_failures, || open_dir_at(parent, name)) {
        Ok(dir) => dir,
        Err(error) if absent(&error) => return Ok(()),
        Err(error) => return Err(error),
    };
    let here = shown.join(name);
    for child in read_dir_names(&dir)? {
        let entry = match stat_at_nofollow(&dir, &child) {
            Ok(entry) => entry,
            Err(error) if absent(&error) => continue,
            Err(error) => return Err(error),
        };
        if entry.is_dir() {
            remove_tree_at(&dir, &child, &here, clear_failures)?;
        } else {
            match with_unblock(&dir, &child, &here, clear_failures, || unlink_at(&dir, &child, false)) {
                Err(error) if absent(&error) => {}
                other => other?,
            }
        }
    }
    drop(dir);
    match with_unblock(parent, name, shown, clear_failures, || unlink_at(parent, name, true)) {
        Err(error) if absent(&error) => Ok(()),
        other => other,
    }
}

/// `force_rmtree(path, dir_fd=parent)` — `parent` 폴더 기술자 안의 이름 `name` 을 그 기술자에 묶어 지운다. `shown` 은 오류 글의 경로다.
/// 시도마다 이름을 링크를 따라가지 않고 본다: 없음(`ENOENT`·`ENOTDIR`)은 성공, 그 밖의 stat 실패는 바로 오류(Python 은 성공, D9),
/// 링크 뿌리는 지우지 않는다. 막힌 항목은 권한을 풀고 그 항목만 한 번 다시 하며, 실패한 시도는 `FORCE_DELETE_RETRY_WAIT` 를 기다려
/// 처음부터 다시 한다. `FORCE_DELETE_RETRIES` 번 뒤 `Cleanup { tree: true }` 다. 중간 성분이 링크로 바뀌면 그 성분을 열지 못해
/// 시도가 실패하고 트리 밖은 건드리지 않는다.
#[cfg(unix)]
pub fn force_rmtree_at(parent: &std::os::fd::OwnedFd, name: &std::ffi::OsStr, shown: &Path) -> Result<(), FsError> {
    use crate::unix_sys::{stat_at_nofollow, ENOENT, ENOTDIR};
    let mut attempt = 0;
    loop {
        attempt += 1;
        let entry = match stat_at_nofollow(parent, name) {
            Ok(entry) => entry,
            Err(error) if matches!(error.raw_os_error(), Some(code) if code == ENOENT || code == ENOTDIR) => return Ok(()),
            Err(error) => return Err(FsError::io(error, shown)),
        };
        let mut clear_failures = Vec::new();
        let base = shown.parent().unwrap_or(Path::new(""));
        let outcome = if entry.is_symlink() {
            Err(FsError::io_without_path(std::io::Error::other(SYMLINK_ROOT_TEXT)))
        } else {
            remove_tree_at(parent, name, base, &mut clear_failures).map_err(FsError::io_without_path)
        };
        let last = match outcome {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        if attempt >= FORCE_DELETE_RETRIES {
            return Err(FsError::Cleanup {
                path: crate::paths::display(shown),
                tree: true,
                attempts: FORCE_DELETE_RETRIES,
                last: Box::new(last),
                clear_failures,
            });
        }
        std::thread::sleep(FORCE_DELETE_RETRY_WAIT);
    }
}

/// 링크를 따라가지 않은 항목 정체성 — Unix `(st_dev, st_ino)`, Windows `(볼륨 번호, 파일 번호)`(`GetFileInformationByHandle`,
/// 재분석 지점을 따라가지 않고 폴더도 연다).
pub fn file_identity_nofollow(path: &Path) -> std::io::Result<(u64, u128)> {
    #[cfg(unix)]
    {
        let entry = crate::unix_sys::lstat_entry(path)?;
        Ok((entry.dev, u128::from(entry.ino)))
    }
    #[cfg(windows)]
    {
        win_identity::file_identity_nofollow(path)
    }
}

#[cfg(windows)]
mod win_identity {
    //! 손으로 적은 kernel32 선언 — 파일 정체성(볼륨 번호와 64비트 파일 번호).
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
    const FILE_READ_ATTRIBUTES: u32 = 0x0080;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(file: *mut c_void, info: *mut ByHandleFileInformation) -> i32;
    }

    pub(super) fn file_identity_nofollow(path: &Path) -> io::Result<(u64, u128)> {
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        // SAFETY: 구조체는 정수뿐이라 0 바이트가 빈 값이다. 핸들은 호출 동안 산다.
        let mut info: ByHandleFileInformation = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as *mut c_void, &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let index = (u128::from(info.file_index_high) << 32) | u128::from(info.file_index_low);
        Ok((u64::from(info.volume_serial_number), index))
    }
}

#[cfg(test)]
mod tree_tests {
    use super::*;
    use crate::tempdir::TempDir;
    use std::time::Instant;

    fn shown(path: &Path) -> String {
        crate::paths::display(path)
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// 쓰기 금지 폴더가 그 안 항목의 지우기를 막는가(root 로 도는 unix 는 막지 않는다). 막지 않으면 권한 시험이 아무것도
    /// 보지 못하므로 그 시험은 실패로 끝낸다(건너뛰지 않는다).
    #[cfg(unix)]
    fn assert_permissions_are_enforced(scratch: &Path) {
        let probe = scratch.join("enforce-probe");
        std::fs::create_dir_all(probe.join("inner")).unwrap();
        set_mode(&probe, 0o500);
        let removed = std::fs::remove_dir(probe.join("inner"));
        set_mode(&probe, 0o700);
        std::fs::remove_dir_all(&probe).unwrap();
        assert!(removed.is_err(), "권한이 지우기를 막지 않는 환경이다(root 등) — 권한 시험이 아무것도 보지 못한다");
    }

    /// 읽기 전용 파일과 쓰기 금지·권한 000 폴더가 든 트리. 맨 `remove_dir_all` 로는 지워지지 않는다.
    #[cfg(unix)]
    fn read_only_tree(at: &Path) -> PathBuf {
        let objects = at.join("objects/10");
        std::fs::create_dir_all(&objects).unwrap();
        std::fs::write(objects.join("a9500e"), b"packed object\n").unwrap();
        set_mode(&objects.join("a9500e"), 0o400);
        set_mode(&objects, 0o500);
        std::fs::create_dir_all(at.join("locked/inner")).unwrap();
        set_mode(&at.join("locked"), 0o000);
        at.to_path_buf()
    }

    #[test]
    fn conf_lock_path_derives_from_the_target_conf() {
        let d = TempDir::new();
        let conf = d.path().join("dest/.project_manager/local.conf");
        let expected = d.path().join("dest/.project_manager/.local").join(LOCAL_CONF_LOCK_NAME);
        assert_eq!(conf_lock_path(&conf), expected);
        local_conf_write_lock(&conf, || {
            assert!(expected.is_file(), "부모 폴더까지 만들고 잠금 파일이 있다");
            Ok(())
        })
        .unwrap();
        assert!(expected.is_file(), "구간 뒤에도 남는다");
        assert!(!conf.exists(), "잠금이 conf 자체를 만들지 않는다");
        // PM 홈이면 보드 잠금과 같은 폴더다.
        let home = crate::paths::home_at(d.path(), None, None).unwrap();
        assert_eq!(conf_lock_path(&home.local_conf).parent(), Some(home.local_dir.as_path()));
    }

    #[test]
    fn absence_is_success() {
        let d = TempDir::new();
        force_rmtree(&d.path().join("never-existed")).unwrap();
        let file = d.path().join("file");
        std::fs::write(&file, "x").unwrap();
        force_rmtree(&file.join("under-file")).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn read_only_tree_is_removed_on_the_second_attempt() {
        let d = TempDir::new();
        assert_permissions_are_enforced(d.path());
        let swallowed = read_only_tree(&d.path().join("swallowed"));
        assert!(std::fs::remove_dir_all(&swallowed).is_err(), "전제: 맨 remove_dir_all 은 실패한다");
        let target = read_only_tree(&d.path().join("target"));
        let started = Instant::now();
        force_rmtree(&target).unwrap();
        assert!(!target.exists());
        assert!(started.elapsed() >= FORCE_DELETE_RETRY_WAIT, "두 번째 시도에서 지운다");
        for dir in [swallowed.join("objects/10"), swallowed.join("locked")] {
            set_mode(&dir, 0o700);
        }
    }

    #[test]
    fn file_root_raises_instead_of_leaving_a_silent_leftover() {
        let d = TempDir::new();
        let not_a_tree = d.path().join("regular.txt");
        std::fs::write(&not_a_tree, "x").unwrap();
        let error = force_rmtree(&not_a_tree).unwrap_err();
        assert!(matches!(error, FsError::Cleanup { tree: true, attempts: 3, .. }), "{error:?}");
        assert_eq!(error.type_name(), "OSError");
        assert!(error.to_string().contains(&shown(&not_a_tree)), "{error}");
        assert!(not_a_tree.exists());
        #[cfg(target_os = "linux")]
        assert_eq!(
            error.to_string(),
            format!(
                "디렉토리 정리 실패 — 3회 시도 후에도 남아 있습니다: {} (NotADirectoryError: [Errno 20] Not a directory: {})",
                shown(&not_a_tree),
                py_repr_str(&shown(&not_a_tree))
            )
        );
    }

    #[test]
    fn retries_then_gives_up_with_the_last_error() {
        let d = TempDir::new();
        let target = d.path().join("locked");
        std::fs::create_dir(&target).unwrap();
        let mut calls = 0;
        let started = Instant::now();
        let error = force_rmtree_with(&target, &mut |_| {
            calls += 1;
            Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "다른 프로세스가 파일을 사용 중"))
        })
        .unwrap_err();
        let waited = started.elapsed();
        assert_eq!(calls, 3, "시도 상한");
        assert!(waited >= FORCE_DELETE_RETRY_WAIT * 2, "시도 사이 두 번 기다린다: {waited:?}");
        assert_eq!(
            error.to_string(),
            format!("디렉토리 정리 실패 — 3회 시도 후에도 남아 있습니다: {} (PermissionError: 다른 프로세스가 파일을 사용 중)", shown(&target))
        );
        assert!(target.is_dir());
    }

    /// D1: 부모 권한 000 이면 lstat 이 권한 오류다 — Python 은 성공으로 끝내고 트리를 남긴다.
    #[cfg(unix)]
    #[test]
    fn unreachable_parent_is_a_permission_error() {
        let d = TempDir::new();
        assert_permissions_are_enforced(d.path());
        let tree = d.path().join("closed/tree");
        std::fs::create_dir_all(&tree).unwrap();
        set_mode(&d.path().join("closed"), 0o000);
        let result = force_rmtree(&tree);
        set_mode(&d.path().join("closed"), 0o700);
        let error = result.unwrap_err();
        assert!(matches!(error, FsError::Io { .. }), "{error:?}");
        assert_eq!(error.type_name(), "PermissionError");
        assert_eq!(error.to_string(), format!("[Errno 13] Permission denied: {}", py_repr_str(&shown(&tree))));
        assert!(tree.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn link_root_is_refused_and_inner_links_are_not_followed() {
        let d = TempDir::new();
        let outside = d.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep"), b"k").unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let error = force_rmtree(&link).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("디렉토리 정리 실패 — 3회 시도 후에도 남아 있습니다: {} (OSError: Cannot call rmtree on a symbolic link)", shown(&link))
        );
        assert!(link.symlink_metadata().is_ok() && outside.join("keep").exists());
        let tree = d.path().join("tree");
        std::fs::create_dir(&tree).unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("inner-link")).unwrap();
        force_rmtree(&tree).unwrap();
        assert!(!tree.exists() && outside.join("keep").exists(), "트리 안 링크를 따라가지 않는다");
    }

    /// Windows: 읽기 전용 파일과 `attrib +R` 폴더와 트리 안 정션이 든 트리를 지우고 정션 너머는 남긴다. 정션 뿌리는 거절한다.
    #[cfg(windows)]
    #[test]
    fn windows_read_only_tree_and_junctions() {
        let d = TempDir::new();
        let base = d.path();
        let tree = base.join("tree");
        std::fs::create_dir_all(tree.join("objects/10")).unwrap();
        let object = tree.join("objects/10/a9500e");
        std::fs::write(&object, b"packed\n").unwrap();
        let mut permissions = std::fs::metadata(&object).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&object, permissions).unwrap();
        let attrib = std::process::Command::new(crate::windows_system::system_dir().unwrap().join("attrib.exe")).arg("+R").arg(plain(&tree.join("objects/10"))).output().unwrap();
        assert!(attrib.status.success(), "{attrib:?}");
        let outside = base.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"k").unwrap();
        junction(&tree.join("j"), &outside);
        force_rmtree(&tree).unwrap();
        assert!(!tree.exists());
        assert!(outside.join("keep.txt").exists(), "정션 너머를 지웠다");
        let root = base.join("jroot");
        junction(&root, &outside);
        let error = force_rmtree(&root).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("디렉토리 정리 실패 — 3회 시도 후에도 남아 있습니다: {} (OSError: Cannot call rmtree on a symbolic link)", shown(&root))
        );
        assert!(outside.join("keep.txt").exists());
        std::fs::remove_dir(&root).unwrap();
    }

    /// Windows: 지우기 공유 없이 열린 파일이 있으면 시도 3번 뒤 `[WinError 32]` 다.
    #[cfg(windows)]
    #[test]
    fn windows_file_held_without_share_delete_fails_after_retries() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        let d = TempDir::new();
        let tree = d.path().join("tree");
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(tree.join("held.txt"), b"x").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(tree.join("held.txt")).unwrap();
        let started = Instant::now();
        let error = force_rmtree(&tree).unwrap_err();
        assert!(started.elapsed() >= FORCE_DELETE_RETRY_WAIT * 2);
        match &error {
            FsError::Cleanup { tree: true, last, .. } => match last.as_ref() {
                FsError::Io { error, path: None, .. } => assert_eq!(error.raw_os_error(), Some(32)),
                other => panic!("마지막 오류가 경로 없는 OS 오류가 아니다: {other:?}"),
            },
            other => panic!("Cleanup 이 아니다: {other:?}"),
        }
        assert!(error.to_string().contains("(PermissionError: [WinError 32] "), "{error}");
        drop(held);
        force_rmtree(&tree).unwrap();
        assert!(!tree.exists());
    }

    /// T-1163 — 임시 자리·잠금 자리·덧붙이는 대상의 정션(홈 밖 폴더)을 따라가지 않는다(681). 홈 밖 폴더는 비어 있고 정션은 남는다.
    #[cfg(windows)]
    #[test]
    fn windows_temp_and_lock_places_refuse_junctions() {
        let d = TempDir::new();
        let base = plain(d.path());
        let home = base.join("home");
        let outside = base.join("outside");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let record = home.join("state.json");
        std::fs::write(&record, "OLD").unwrap();
        let (temp, lock, log) = (home.join("state.json.tmp"), home.join("board.lock"), home.join("log.md"));
        for at in [&temp, &lock, &log] {
            junction(at, &outside);
        }
        let written = write_atomic(&record, b"NEW").unwrap_err();
        assert!(written.to_string().starts_with("[WinError 681] "), "{written}");
        let ran = std::cell::Cell::new(false);
        let locked = exclusive_file_lock(&lock, DEFAULT_LOCK_MODE, || {
            ran.set(true);
            Ok(())
        });
        let Err(PmError::Engine(error)) = locked else { panic!("엔진 오류가 아니다: {locked:?}") };
        assert!(error.detail.starts_with("[WinError 681] "), "{error:?}");
        assert!(!ran.get(), "몸통이 돌았다");
        let appended = append_atomic(&log, "x").unwrap_err();
        assert!(appended.to_string().starts_with("[WinError 681] "), "{appended}");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        assert_eq!(std::fs::read_to_string(&record).unwrap(), "OLD");
        for at in [&temp, &lock, &log] {
            assert!(at.symlink_metadata().unwrap().file_type().is_symlink());
            std::fs::remove_dir(at).unwrap();
        }
    }

    /// `TempDir` 의 `\\?\` 접두를 뗀 경로(`attrib`·`mklink` 는 접두 경로를 받지 않는다).
    #[cfg(windows)]
    fn plain(path: &Path) -> PathBuf {
        let text = shown(path);
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    }

    #[cfg(windows)]
    fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new(crate::windows_system::system_dir().unwrap().join("cmd.exe"))
            .args(["/C", "mklink", "/J"])
            .arg(plain(link))
            .arg(plain(target))
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

// ── 소유자 전용 접근 (R4-03, Python `infra/fs.py` 의 ACL 묶음) ───────────────

/// 소유자 전용 파일 권한(POSIX).
pub const OWNER_ONLY_FILE_MODE: u32 = 0o600;
/// 소유자 전용 폴더 권한(POSIX).
pub const OWNER_ONLY_DIR_MODE: u32 = 0o700;
/// ACL 도구 실행 시간 제한.
#[cfg(any(windows, test))]
const ACL_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// 자식이 끝나기를 기다리는 확인 간격.
#[cfg(windows)]
const ACL_EXIT_POLL: std::time::Duration = std::time::Duration::from_millis(10);
/// 현재 계정 SID 조회(`"DOMAIN\user","S-1-5-21-…"` 한 줄).
#[cfg(any(windows, test))]
const OWNER_SID_COMMAND: [&str; 5] = ["whoami", "/user", "/fo", "csv", "/nh"];
#[cfg(any(windows, test))]
const SID_TOKEN_PATTERN: &str = r"S-1-\d+(?:-\d+)+";
/// 파일·폴더에 주는 권한(폴더는 상속 ACE).
#[cfg(any(windows, test))]
const ACL_FILE_RIGHTS: &str = "(F)";
#[cfg(any(windows, test))]
const ACL_DIR_RIGHTS: &str = "(OI)(CI)(F)";
/// SID 조회가 실패했을 때 쓰는 값(Python 의 `rc=1, ""`).
#[cfg(any(windows, test))]
const SID_LOOKUP_FAILED_RC: i32 = 1;

/// 프로세스마다 한 번 조회한 현재 계정 SID(실제 실행기 값만).
#[cfg(windows)]
static CACHED_OWNER_SID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// 소유자 전용 접근 제한을 걸지 못했다(Python `AccessRestrictionError`). 표시는 Python `str(exc)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRestrictionError(String);

impl AccessRestrictionError {
    pub const TYPE_NAME: &'static str = "AccessRestrictionError";
}

impl std::fmt::Display for AccessRestrictionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<AccessRestrictionError> for EngineError {
    fn from(error: AccessRestrictionError) -> Self {
        EngineError::new(AccessRestrictionError::TYPE_NAME, error.0)
    }
}

/// ACL 도구 실행 실패 — 띄우지 못함과 시간 초과.
#[cfg(any(windows, test))]
#[derive(Debug)]
enum AclRunError {
    Os(std::io::Error),
    Timeout(Vec<String>),
}

#[cfg(any(windows, test))]
impl From<AclRunError> for EngineError {
    fn from(error: AclRunError) -> Self {
        match error {
            AclRunError::Os(error) => EngineError::new(io_type_name(&error), os_error_text(&error)),
            AclRunError::Timeout(argv) => EngineError::new(
                "TimeoutExpired",
                format!("Command '{}' timed out after {} seconds", pm_pycompat::pyfmt::py_repr_str_list(&argv), ACL_COMMAND_TIMEOUT.as_secs()),
            ),
        }
    }
}

/// ACL 도구(`whoami`, `icacls`) 실행기 — `(종료 코드, 표준 출력 뒤 표준 오류)`.
#[cfg(any(windows, test))]
trait AclRunner {
    fn run(&self, argv: &[&str]) -> Result<(i32, String), AclRunError>;
}

/// 실제 실행기 — 시스템 폴더의 `<이름>.exe` 를 환경 변수 표로 띄우고 20초를 넘기면 끝낸다(PATH 앞의 같은 이름 도구를 띄우지 않는다,
/// T-1161). 출력은 Windows ANSI 코드 페이지(`CP_ACP`)로 푼다.
#[cfg(windows)]
struct RealAclRunner<'a> {
    env: &'a crate::env::Env,
    system_dir: PathBuf,
}

#[cfg(windows)]
impl<'a> RealAclRunner<'a> {
    /// 시스템 폴더를 얻지 못하면 엔진 오류다(이름만으로 띄우지 않는다).
    fn new(env: &'a crate::env::Env) -> Result<Self, EngineError> {
        Ok(RealAclRunner { env, system_dir: crate::windows_system::system_dir()? })
    }
}

#[cfg(windows)]
impl AclRunner for RealAclRunner<'_> {
    fn run(&self, argv: &[&str]) -> Result<(i32, String), AclRunError> {
        use std::io::Read;
        use std::process::{Command, Stdio};
        let Some((program, args)) = argv.split_first() else {
            return Err(AclRunError::Os(std::io::Error::from(std::io::ErrorKind::InvalidInput)));
        };
        let mut child = Command::new(self.system_dir.join(format!("{program}.exe")))
            .args(args)
            .env_clear()
            .envs(self.env.iter())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(AclRunError::Os)?;
        let pipes: Vec<Box<dyn Read + Send>> = vec![
            Box::new(child.stdout.take().ok_or_else(|| AclRunError::Os(std::io::Error::other("표준 출력 파이프 없음")))?),
            Box::new(child.stderr.take().ok_or_else(|| AclRunError::Os(std::io::Error::other("표준 오류 파이프 없음")))?),
        ];
        let readers: Vec<std::thread::JoinHandle<std::io::Result<Vec<u8>>>> = pipes
            .into_iter()
            .map(|mut pipe| std::thread::spawn(move || {
                let mut buffer = Vec::new();
                pipe.read_to_end(&mut buffer).map(|_| buffer)
            }))
            .collect();
        let deadline = std::time::Instant::now() + ACL_COMMAND_TIMEOUT;
        let status = loop {
            match child.try_wait().map_err(AclRunError::Os)? {
                Some(status) => break status,
                None if std::time::Instant::now() >= deadline => {
                    child.kill().and_then(|()| child.wait().map(drop)).map_err(AclRunError::Os)?;
                    return Err(AclRunError::Timeout(argv.iter().map(|arg| arg.to_string()).collect()));
                }
                None => std::thread::sleep(ACL_EXIT_POLL),
            }
        };
        let mut payload = Vec::new();
        for reader in readers {
            let bytes = reader.join().map_err(|_| AclRunError::Os(std::io::Error::other("출력 읽기 스레드가 멈췄다")))?.map_err(AclRunError::Os)?;
            payload.extend(bytes);
        }
        Ok((crate::git::exit_code(status), decode_console_output(&payload)))
    }
}

/// 콘솔 도구 출력 — 시스템 ANSI 코드 페이지(`MultiByteToWideChar(CP_ACP)`).
#[cfg(windows)]
fn decode_console_output(bytes: &[u8]) -> String {
    const CP_ACP: u32 = 0;
    #[link(name = "kernel32")]
    extern "system" {
        fn MultiByteToWideChar(code_page: u32, flags: u32, source: *const u8, source_len: i32, wide: *mut u16, wide_len: i32) -> i32;
    }
    if bytes.is_empty() {
        return String::new();
    }
    let Ok(length) = i32::try_from(bytes.len()) else { return String::from_utf8_lossy(bytes).into_owned() };
    // SAFETY: 입력 버퍼는 length 바이트이고, 첫 호출은 출력 버퍼 없이 필요한 길이만 묻는다.
    let needed = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), length, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut wide = vec![0u16; needed as usize];
    // SAFETY: 출력 버퍼는 needed 칸이다.
    let written = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), length, wide.as_mut_ptr(), needed) };
    String::from_utf16_lossy(&wide[..written.max(0) as usize])
}

/// `current_owner_principal` — `USERDOMAIN\USERNAME`(도메인이 없으면 사용자 이름). `USERNAME` 이 비면 Python `getpass.getuser()`
/// 처럼 `LOGNAME`·`USER`·`LNAME`·`USERNAME` 차례로 찾고, 없으면 `OSError` 다(Unix 의 passwd 찾기는 옮기지 않았다: ACL 은 Windows
/// 에서만 쓴다).
pub fn current_owner_principal(env: &crate::env::Env) -> Result<String, EngineError> {
    let value = |name: &str| -> Result<String, EngineError> { Ok(env.get(name)?.map(|text| pm_pycompat::pyfmt::py_strip(text).to_string()).unwrap_or_default()) };
    let mut user = value("USERNAME")?;
    if user.is_empty() {
        let mut found = None;
        for name in ["LOGNAME", "USER", "LNAME", "USERNAME"] {
            if let Some(text) = env.get(name)?.filter(|text| !text.is_empty()) {
                found = Some(text.to_string());
                break;
            }
        }
        user = found.ok_or_else(|| EngineError::new("OSError", "No username set in the environment"))?;
    }
    let domain = value("USERDOMAIN")?;
    Ok(if domain.is_empty() || user.is_empty() { user } else { format!("{domain}\\{user}") })
}

/// `_parse_whoami_sid` — 출력의 마지막 SID 토큰(이름이 앞, SID 가 뒤).
#[cfg(any(windows, test))]
fn parse_whoami_sid(output: &str) -> Option<String> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(SID_TOKEN_PATTERN).expect("상수 정규식"));
    re.find_iter(output).last().map(|found| found.as_str().to_string())
}

/// SID 조회 한 번 — `whoami` 를 띄우지 못하면 실패 값(rc 1)으로 보고 이름 대체로 넘긴다. 시간 초과는 엔진 오류다.
#[cfg(any(windows, test))]
fn owner_sid_with(runner: &dyn AclRunner) -> Result<Option<String>, EngineError> {
    let (rc, output) = match runner.run(&OWNER_SID_COMMAND) {
        Ok(result) => result,
        Err(AclRunError::Os(_)) => (SID_LOOKUP_FAILED_RC, String::new()),
        Err(timeout) => return Err(timeout.into()),
    };
    Ok(if rc == 0 { parse_whoami_sid(&output) } else { None })
}

/// 프로세스마다 한 번 조회하고 그 값을 다시 쓴다(조회 실패도 기억한다).
#[cfg(any(windows, test))]
fn cached_sid(cell: &std::sync::OnceLock<Option<String>>, lookup: impl FnOnce() -> Result<Option<String>, EngineError>) -> Result<Option<String>, EngineError> {
    if let Some(sid) = cell.get() {
        return Ok(sid.clone());
    }
    let sid = lookup()?;
    Ok(cell.get_or_init(|| sid).clone())
}

/// `current_owner_sid` — 현재 계정 SID(조회 실패면 None). 실제 실행기 값을 프로세스마다 한 번 기억한다.
#[cfg(windows)]
pub fn current_owner_sid(env: &crate::env::Env) -> Result<Option<String>, EngineError> {
    cached_sid(&CACHED_OWNER_SID, || owner_sid_with(&RealAclRunner::new(env)?))
}

/// `*<SID>` 또는 계정 이름.
#[cfg(any(windows, test))]
fn grant_from(sid: Option<String>, env: &crate::env::Env) -> Result<String, EngineError> {
    match sid {
        Some(sid) => Ok(format!("*{sid}")),
        None => current_owner_principal(env),
    }
}

/// `owner_grant_principal` — `icacls /grant` 에 넘길 주체(SID 우선, 실패 시 계정 이름).
#[cfg(windows)]
pub fn owner_grant_principal(env: &crate::env::Env) -> Result<String, EngineError> {
    grant_from(current_owner_sid(env)?, env)
}

/// Python `f"{type(exc).__name__}: {exc}"`.
fn named_failure(error: &FsError) -> String {
    format!("{}: {error}", error.type_name())
}

/// POSIX 수단 — 파일 0600, 폴더 0700(링크를 따라간다). Windows 비시험 빌드는 ACL 수단만 쓴다.
#[cfg(any(not(windows), test))]
fn restrict_posix(path: &Path) -> Result<(), AccessRestrictionError> {
    let shown = crate::paths::display(path);
    let metadata = std::fs::metadata(path)
        .map_err(|error| AccessRestrictionError(format!("접근 제한 대상 확인 실패: {shown} ({})", named_failure(&FsError::io(error, path)))))?;
    let mode = if metadata.is_dir() { OWNER_ONLY_DIR_MODE } else { OWNER_ONLY_FILE_MODE };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|error| AccessRestrictionError(format!("접근 제한 실패: {shown} ({})", named_failure(&FsError::io(error, path)))))?;
    }
    #[cfg(not(unix))]
    let _unused_on_this_platform = mode;
    Ok(())
}

/// ACL 수단 — `icacls <경로> /inheritance:r /grant:r <주체>:<권한>`. 0 밖의 종료 코드와 실행 불가는 `AccessRestrictionError`(쓴 주체와
/// 출력 글을 싣는다), 시간 초과는 엔진 오류다.
#[cfg(any(windows, test))]
fn restrict_acl(path: &Path, runner: &dyn AclRunner, grant: &str) -> Result<Result<(), AccessRestrictionError>, EngineError> {
    let shown = crate::paths::display(path);
    if grant.is_empty() {
        return Ok(Err(AccessRestrictionError(format!("접근 제한 실패 — 현재 계정(SID·이름)을 확인하지 못했습니다: {shown}"))));
    }
    let rights = match is_dir(path) {
        Ok(true) => ACL_DIR_RIGHTS,
        Ok(false) => ACL_FILE_RIGHTS,
        Err(error) => return Ok(Err(AccessRestrictionError(format!("접근 제한 대상 확인 실패: {shown} ({})", named_failure(&error))))),
    };
    let grant_arg = format!("{grant}:{rights}");
    match runner.run(&["icacls", &shown, "/inheritance:r", "/grant:r", &grant_arg]) {
        Ok((0, _)) => Ok(Ok(())),
        Ok((rc, output)) => Ok(Err(AccessRestrictionError(format!(
            "접근 제한 실패 — icacls rc={rc} (주체={grant}): {shown}\n{}",
            pm_pycompat::pyfmt::py_strip(&output)
        )))),
        Err(AclRunError::Os(error)) => Ok(Err(AccessRestrictionError(format!(
            "접근 제한 실패 — icacls 실행 불가: {shown} ({}: {})",
            io_type_name(&error),
            os_error_text(&error)
        )))),
        Err(timeout) => Err(timeout.into()),
    }
}

/// `restrict_to_owner` — `path` 를 소유자 전용 접근으로 제한한다(POSIX 0600·0700, Windows SID 주체 `icacls`). 제한을 걸지 못하면
/// 안쪽 `AccessRestrictionError`, 시간 초과·환경 변수 오류는 엔진 오류다.
pub fn restrict_to_owner(path: &Path, env: &crate::env::Env) -> Result<Result<(), AccessRestrictionError>, EngineError> {
    #[cfg(not(windows))]
    {
        let _unused_on_this_platform = env;
        Ok(restrict_posix(path))
    }
    #[cfg(windows)]
    {
        let grant = owner_grant_principal(env)?;
        restrict_acl(path, &RealAclRunner::new(env)?, &grant)
    }
}

#[cfg(test)]
mod acl_tests {
    //! Python `test_file_lock.py` 의 ACL 시험 — 실행기를 바꿔 끼워 모든 OS 에서 argv·대체·오류 글을 본다.
    use super::*;
    use crate::env::Env;
    use crate::tempdir::TempDir;
    use std::cell::RefCell;

    const PROBE_SID: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";

    /// 가짜 ACL 실행기 — `whoami` 와 `icacls` 를 정한 대로 답하고 호출을 기록한다.
    struct FakeAcl {
        whoami: Result<(i32, String), fn() -> AclRunError>,
        icacls: Result<(i32, String), fn() -> AclRunError>,
        calls: RefCell<Vec<Vec<String>>>,
    }

    impl FakeAcl {
        fn new() -> FakeAcl {
            FakeAcl { whoami: Ok((0, format!("\"HOST-1\\someone\",\"{PROBE_SID}\"\n"))), icacls: Ok((0, String::new())), calls: RefCell::new(Vec::new()) }
        }
    }

    impl AclRunner for FakeAcl {
        fn run(&self, argv: &[&str]) -> Result<(i32, String), AclRunError> {
            self.calls.borrow_mut().push(argv.iter().map(|arg| arg.to_string()).collect());
            let answer = if argv[0] == "whoami" { &self.whoami } else { &self.icacls };
            answer.clone().map_err(|make| make())
        }
    }

    fn env() -> Env {
        Env::from_pairs([("USERDOMAIN", "HOST-1"), ("USERNAME", "someone")])
    }

    /// SID 조회부터 `icacls` 까지(실제 `restrict_to_owner` 의 ACL 갈래와 같은 차례).
    fn restrict_with(path: &Path, acl: &FakeAcl) -> Result<Result<(), AccessRestrictionError>, EngineError> {
        let grant = grant_from(owner_sid_with(acl)?, &env())?;
        restrict_acl(path, acl, &grant)
    }

    #[test]
    fn restrict_to_owner_applies_posix_owner_only_permissions() {
        let d = TempDir::new();
        let target = d.path().join("auth.json");
        std::fs::write(&target, "{}").unwrap();
        let directory = d.path().join("home");
        std::fs::create_dir(&directory).unwrap();
        restrict_posix(&target).unwrap();
        restrict_posix(&directory).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, OWNER_ONLY_FILE_MODE);
            assert_eq!(std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777, OWNER_ONLY_DIR_MODE);
            assert!(restrict_to_owner(&target, &env()).unwrap().is_ok());
        }
        let missing = d.path().join("none");
        let error = restrict_posix(&missing).unwrap_err();
        assert!(error.to_string().starts_with(&format!("접근 제한 대상 확인 실패: {} (FileNotFoundError: ", crate::paths::display(&missing))), "{error}");
        assert_eq!(EngineError::from(error).kind, "AccessRestrictionError");
    }

    #[test]
    fn restrict_to_owner_grants_by_sid_on_platforms_where_chmod_is_inert() {
        let d = TempDir::new();
        let target = d.path().join("prompt.md");
        std::fs::write(&target, "검토 diff").unwrap();
        let directory = d.path().join("transport");
        std::fs::create_dir(&directory).unwrap();
        let acl = FakeAcl::new();
        restrict_with(&target, &acl).unwrap().unwrap();
        restrict_with(&directory, &acl).unwrap().unwrap();
        let calls = acl.calls.borrow();
        assert_eq!(calls[0], OWNER_SID_COMMAND);
        let icacls: Vec<&Vec<String>> = calls.iter().filter(|argv| argv[0] == "icacls").collect();
        assert_eq!(icacls[0], &["icacls", &crate::paths::display(&target), "/inheritance:r", "/grant:r", &format!("*{PROBE_SID}:(F)")]);
        assert_eq!(icacls[1], &["icacls", &crate::paths::display(&directory), "/inheritance:r", "/grant:r", &format!("*{PROBE_SID}:(OI)(CI)(F)")]);
    }

    #[test]
    fn restrict_to_owner_falls_back_to_the_account_name_without_a_sid() {
        let d = TempDir::new();
        let target = d.path().join("prompt.md");
        std::fs::write(&target, "x").unwrap();
        for whoami in [Ok((1, String::new())), Ok((0, "SID 없음".to_string())), Err((|| AclRunError::Os(std::io::Error::from(std::io::ErrorKind::NotFound))) as fn() -> AclRunError)] {
            let acl = FakeAcl { whoami, ..FakeAcl::new() };
            restrict_with(&target, &acl).unwrap().unwrap();
            assert_eq!(acl.calls.borrow().last().unwrap()[4], "HOST-1\\someone:(F)");
        }
        assert_eq!(current_owner_principal(&Env::from_pairs([("USERNAME", " me ")])).unwrap(), "me");
        assert_eq!(current_owner_principal(&Env::from_pairs([("USERNAME", ""), ("USER", "u2"), ("USERDOMAIN", "D")])).unwrap(), "D\\u2");
        assert_eq!(current_owner_principal(&Env::from_pairs([("PATH", "x")])).unwrap_err().detail, "No username set in the environment");
    }

    #[test]
    fn restrict_to_owner_raises_when_the_acl_tool_fails() {
        let d = TempDir::new();
        let target = d.path().join("prompt.md");
        std::fs::write(&target, "x").unwrap();
        let shown = crate::paths::display(&target);
        let acl = FakeAcl { icacls: Ok((1332, "계정 이름과 보안 ID 간에 매핑이...\r\n".into())), ..FakeAcl::new() };
        let error = restrict_with(&target, &acl).unwrap().unwrap_err();
        assert_eq!(error.to_string(), format!("접근 제한 실패 — icacls rc=1332 (주체=*{PROBE_SID}): {shown}\n계정 이름과 보안 ID 간에 매핑이..."));
        let missing_tool = FakeAcl { icacls: Err(|| AclRunError::Os(std::io::Error::from_raw_os_error(2))), ..FakeAcl::new() };
        assert!(restrict_with(&target, &missing_tool).unwrap().unwrap_err().to_string().starts_with(&format!("접근 제한 실패 — icacls 실행 불가: {shown} (FileNotFoundError: ")));
        let slow = FakeAcl { icacls: Err(|| AclRunError::Timeout(vec!["icacls".into(), "x".into()])), ..FakeAcl::new() };
        let error = restrict_with(&target, &slow).unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("TimeoutExpired", "Command '['icacls', 'x']' timed out after 20 seconds"));
        let slow_whoami = FakeAcl { whoami: Err(|| AclRunError::Timeout(vec!["whoami".into()])), ..FakeAcl::new() };
        assert_eq!(restrict_with(&target, &slow_whoami).unwrap_err().kind, "TimeoutExpired");
        assert_eq!(restrict_acl(&target, &FakeAcl::new(), "").unwrap().unwrap_err().to_string(), format!("접근 제한 실패 — 현재 계정(SID·이름)을 확인하지 못했습니다: {shown}"));
    }

    /// 실제 조회는 프로세스마다 한 번이다(조회 실패도 기억한다). 바꿔 끼운 실행기는 기억에 닿지 않는다.
    #[test]
    fn owner_sid_lookup_is_cached_for_the_real_runner() {
        let cell = std::sync::OnceLock::new();
        let spawns = RefCell::new(0);
        let lookup = || {
            *spawns.borrow_mut() += 1;
            owner_sid_with(&FakeAcl::new())
        };
        assert_eq!(cached_sid(&cell, lookup).unwrap().as_deref(), Some(PROBE_SID));
        assert_eq!(cached_sid(&cell, lookup).unwrap().as_deref(), Some(PROBE_SID));
        assert_eq!(*spawns.borrow(), 1);
        assert_eq!(owner_sid_with(&FakeAcl { whoami: Ok((1, String::new())), ..FakeAcl::new() }).unwrap(), None);
        let failed = std::sync::OnceLock::new();
        assert_eq!(cached_sid(&failed, || Ok(None)).unwrap(), None);
        assert_eq!(cached_sid(&failed, || panic!("다시 묻지 않는다")).unwrap(), None);
    }

    /// `whoami` 출력의 마지막 SID 토큰을 쓴다(표 형식이어도 같은 규칙).
    #[test]
    fn whoami_sid_is_the_last_token() {
        assert_eq!(parse_whoami_sid(&format!("\"HOST-1\\S-1-5-21-9-9\",\"{PROBE_SID}\"\n")).as_deref(), Some(PROBE_SID));
        assert_eq!(parse_whoami_sid("USER INFORMATION\n\nUser Name   SID\n=========== ========\nhost\\someone S-1-5-21-7-8-9\n").as_deref(), Some("S-1-5-21-7-8-9"));
        assert_eq!(parse_whoami_sid("S-1-5 없음"), None);
        assert_eq!(parse_whoami_sid(""), None);
    }

    /// Windows 실제 `icacls`: 제한 뒤 되읽은 ACE 는 하나이고 출력은 코드 페이지로 풀린다.
    #[cfg(windows)]
    #[test]
    fn restrict_to_owner_real_icacls_leaves_one_entry() {
        let d = TempDir::new();
        let shown = crate::paths::display(d.path());
        let plain = PathBuf::from(shown.strip_prefix(r"\\?\").unwrap_or(&shown));
        let target = plain.join("secret.txt");
        std::fs::write(&target, "x").unwrap();
        let env = Env::capture();
        restrict_to_owner(&target, &env).unwrap().unwrap();
        let (rc, output) = RealAclRunner::new(&env).unwrap().run(&["icacls", &crate::paths::display(&target)]).unwrap();
        assert_eq!(rc, 0, "{output}");
        assert_eq!(output.lines().filter(|line| line.contains(":(")).count(), 1, "{output}");
    }

    /// T-1161 — 환경 PATH 맨 앞에 같은 이름 실행 파일(시스템 폴더 `hostname.exe` 의 복사본 `whoami.exe`·`icacls.exe`)이 있어도 시스템 폴더의
    /// ACL 도구를 띄운다. 이 시험은 고치기 전 코드에서도 컴파일되게 새 함수를 쓰지 않고, 복사 원본과 확인용 `icacls` 를 `SystemRoot` 로
    /// 찾는다(시험 전용).
    #[cfg(windows)]
    #[test]
    fn restrict_to_owner_ignores_same_named_tools_ahead_in_path() {
        let d = TempDir::new();
        let shown = crate::paths::display(d.path());
        let plain = PathBuf::from(shown.strip_prefix(r"\\?\").unwrap_or(&shown));
        let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot")).join("System32");
        let decoys = plain.join("decoys");
        std::fs::create_dir(&decoys).unwrap();
        for name in ["whoami.exe", "icacls.exe"] {
            std::fs::copy(system.join("hostname.exe"), decoys.join(name)).unwrap();
        }
        let target = plain.join("secret.txt");
        std::fs::write(&target, "x").unwrap();
        let captured = Env::capture();
        let inherited = captured.get_os("PATH").map(std::env::split_paths).into_iter().flatten();
        let path = std::env::join_paths(std::iter::once(decoys.clone()).chain(inherited)).unwrap();
        let rest = captured.without(&["PATH".to_string()]);
        let env = Env::from_pairs(rest.iter().map(|(name, value)| (name.to_os_string(), value.to_os_string())).chain([("PATH".into(), path)]));
        restrict_to_owner(&target, &env).unwrap().unwrap();
        let shown_acl = std::process::Command::new(system.join("icacls.exe")).arg(&target).output().unwrap();
        let output = String::from_utf8_lossy(&shown_acl.stdout);
        assert!(shown_acl.status.success(), "{output}");
        assert_eq!(output.lines().filter(|line| line.contains(":(")).count(), 1, "{output}");
    }
}
