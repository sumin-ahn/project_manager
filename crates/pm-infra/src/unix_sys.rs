//! Unix 시스템 호출과 OS 마다 값이 다른 상수 — `libc` crate 를 부르는 유일한 자리다.
//!
//! 바깥은 이 모듈의 함수와 상수만 쓴다. 값과 서명의 출처는 `libc` 0.2.191 이 대상(OS·아키텍처)마다 둔 정의다(예: `ELOOP` 은
//! Linux x86_64·aarch64 40, Linux mips 90·sparc 62, macOS·FreeBSD·NetBSD·OpenBSD 62). 폴더 기술자 기준 열기는 성분마다
//! 링크를 따라가지 않는다(`O_NOFOLLOW`).

use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// 고리 링크(또는 `O_NOFOLLOW` 가 만난 링크).
pub const ELOOP: i32 = libc::ELOOP;
/// 일부 BSD 가 `O_NOFOLLOW` 링크에 내는 번호.
pub const EMLINK: i32 = libc::EMLINK;
/// 경로 성분이 폴더가 아니다.
pub const ENOTDIR: i32 = libc::ENOTDIR;
/// FIFO·장치 등 일반 파일이 아닌 것.
pub const ENXIO: i32 = libc::ENXIO;

fn c_name(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn owned(fd: libc::c_int) -> io::Result<OwnedFd> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd 는 방금 받은 열린 기술자이고 다른 곳이 갖지 않는다. OwnedFd 가 한 번 닫는다.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// 폴더를 `O_RDONLY | O_DIRECTORY | O_CLOEXEC` 로 연다(경로의 링크는 따라간다).
pub fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    let path = c_name(path.as_os_str())?;
    // SAFETY: path 는 NUL 로 끝나는 글이다.
    owned(unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) })
}

/// 폴더를 마지막 성분의 링크를 따라가지 않고 연다(`O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`).
pub fn open_dir_nofollow(path: &Path) -> io::Result<OwnedFd> {
    let path = c_name(path.as_os_str())?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: path 는 NUL 로 끝나는 글이다.
    owned(unsafe { libc::open(path.as_ptr(), flags) })
}

/// `dir` 안의 폴더 `name` 을 링크를 따라가지 않고 연다(`openat(…, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`).
pub fn open_dir_at(dir: &OwnedFd, name: &OsStr) -> io::Result<OwnedFd> {
    let name = c_name(name)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: dir 는 살아 있는 열린 기술자, name 은 NUL 로 끝나는 글이다.
    owned(unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) })
}

/// `dir` 안에 폴더 `name` 을 만든다(`mkdirat`, 권한은 umask 적용).
pub fn mkdir_at(dir: &OwnedFd, name: &OsStr, mode: u32) -> io::Result<()> {
    let name = c_name(name)?;
    // SAFETY: dir 는 살아 있는 열린 기술자, name 은 NUL 로 끝나는 글이다.
    let rc = unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), mode as libc::mode_t) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `dir` 안에 새 파일 `name` 을 링크를 따라가지 않고 만든다(`openat(…, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC,
/// mode)`). 이름이 이미 있으면(끊긴 링크 포함) `AlreadyExists` 다.
pub fn create_new_file_at(dir: &OwnedFd, name: &OsStr, mode: u32) -> io::Result<File> {
    let name = c_name(name)?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: dir 는 살아 있는 열린 기술자, name 은 NUL 로 끝나는 글이다. 가변 인자 mode 는 C 의 기본 인자 승격 꼴(c_uint)이다.
    let fd = owned(unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, mode as libc::c_uint) })?;
    Ok(File::from(fd))
}

/// 있는 파일 내용 열기의 접근 방식(R6-02).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileAccess {
    Read,
    ReadWrite,
    /// 쓰기 전용, 0 으로 자른다(`O_TRUNC`). 없으면 만들지 않는다.
    WriteTruncate,
}

/// `dir` 안의 있는 파일 `name` 을 링크를 따라가지 않고 연다(`openat(…, <접근> | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)`).
/// `O_NONBLOCK` 은 FIFO·장치에서 열기가 멈추지 않게 한다(일반 파일에는 뜻이 없다). 종류 확인은 부르는 쪽이 연 파일로 한다.
pub fn open_file_at(dir: &OwnedFd, name: &OsStr, access: FileAccess) -> io::Result<File> {
    let name = c_name(name)?;
    let access_flags = match access {
        FileAccess::Read => libc::O_RDONLY,
        FileAccess::ReadWrite => libc::O_RDWR,
        FileAccess::WriteTruncate => libc::O_WRONLY | libc::O_TRUNC,
    };
    let flags = access_flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: dir 는 살아 있는 열린 기술자, name 은 NUL 로 끝나는 글이다.
    let fd = owned(unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) })?;
    Ok(File::from(fd))
}

/// 쓰기 기술자 `fd` 의 읽는 쪽이 사라졌는가 — `poll`(기다리지 않음)의 결과에 `POLLERR` 또는 `POLLHUP` 이 있으면 참이다.
/// 열려 있지 않은 기술자(`POLLNVAL`)는 거짓이다(그 스트림은 출력기가 쓸 때 스스로 실패를 기록한다). `EINTR` 은 다시 부르고 그
/// 밖의 실패는 오류다. 대화형 git 을 띄우기 전에 닫힌 표준 출력·오류를 알아내는 데 쓴다(T-1114 설계 7.3절).
pub fn reader_gone(fd: std::os::fd::RawFd) -> io::Result<bool> {
    const NO_WAIT: libc::c_int = 0;
    let mut entry = libc::pollfd { fd, events: 0, revents: 0 };
    loop {
        // SAFETY: entry 는 이 함수의 지역 값 하나이고 개수 1 과 맞다.
        let ready = unsafe { libc::poll(&mut entry, 1, NO_WAIT) };
        if ready >= 0 {
            return Ok(entry.revents & (libc::POLLERR | libc::POLLHUP) != 0);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// passwd 조회 버퍼의 처음 크기와 상한(`ERANGE` 면 두 배로 늘려 다시 부른다).
const PASSWD_BUFFER_START: usize = 1024;
const PASSWD_BUFFER_LIMIT: usize = 1 << 20;

/// `getpw*_r` 의 "그런 항목 없음" 결과 — 결과 포인터가 NULL 이거나, 구현에 따라 이 번호들을 낸다(getpwnam_r(3) 의
/// "The given name or uid was not found" 목록).
fn passwd_not_found(code: libc::c_int) -> bool {
    [0, libc::ENOENT, libc::ESRCH, libc::EBADF, libc::EPERM].contains(&code)
}

/// `getpw*_r` 하나를 부르는 꼴 — (항목 자리, 버퍼, 버퍼 길이, 결과 자리) 를 받아 오류 번호를 돌려준다.
fn passwd_home(call: impl Fn(*mut libc::passwd, *mut libc::c_char, libc::size_t, *mut *mut libc::passwd) -> libc::c_int)
    -> io::Result<Option<std::ffi::OsString>> {
    use std::os::unix::ffi::OsStringExt;
    let mut size = PASSWD_BUFFER_START;
    loop {
        let mut buffer = vec![0 as libc::c_char; size];
        // SAFETY: passwd 는 C 구조체라 0 바이트가 올바른 빈 값이다(포인터는 NULL).
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let code = call(&mut entry, buffer.as_mut_ptr(), buffer.len(), &mut result);
        if code == libc::ERANGE && size < PASSWD_BUFFER_LIMIT {
            size *= 2;
            continue;
        }
        if result.is_null() {
            return if passwd_not_found(code) { Ok(None) } else { Err(io::Error::from_raw_os_error(code)) };
        }
        if entry.pw_dir.is_null() {
            return Ok(None);
        }
        // SAFETY: 성공한 호출의 pw_dir 은 buffer 안의 NUL 로 끝나는 글이고 buffer 는 아직 살아 있다.
        let home = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
        return Ok(Some(std::ffi::OsString::from_vec(home.to_bytes().to_vec())));
    }
}

/// `pwd.getpwnam(name).pw_dir` — 없는 사용자는 None, 그 밖의 조회 실패는 OS 오류다(Python 은 모두 KeyError 로 본다).
/// 이름에 NUL 이 있으면 없는 사용자다.
pub(crate) fn passwd_home_by_name(name: &OsStr) -> io::Result<Option<std::ffi::OsString>> {
    let Ok(name) = CString::new(name.as_bytes()) else { return Ok(None) };
    // SAFETY: name 은 NUL 로 끝나는 글이고 나머지 포인터는 passwd_home 이 살아 있는 자리를 준다.
    passwd_home(|entry, buffer, size, result| unsafe { libc::getpwnam_r(name.as_ptr(), entry, buffer, size, result) })
}

/// `pwd.getpwuid(os.getuid()).pw_dir` — 항목이 없으면 None.
pub(crate) fn passwd_home_of_current_user() -> io::Result<Option<std::ffi::OsString>> {
    // SAFETY: getuid 는 실패하지 않는다. 나머지 포인터는 passwd_home 이 살아 있는 자리를 준다.
    let uid = unsafe { libc::getuid() };
    passwd_home(|entry, buffer, size, result| unsafe { libc::getpwuid_r(uid, entry, buffer, size, result) })
}

// ── 하네스 프로세스 트리와 Ctrl+C (R4-05) ─────────────────────────────────────

/// 대상 프로세스·그룹이 없다(`killpg` 의 "끊을 것 없음").
pub const ESRCH: i32 = libc::ESRCH;

/// 자식 쪽 `pre_exec` 에서 새 세션을 연다(Python `start_new_session=True`). 비동기 신호 안전 함수 하나만 부른다.
pub fn setsid_in_child() -> io::Result<()> {
    // SAFETY: setsid 는 인자가 없고 fork 와 exec 사이에 불러도 되는 함수다.
    if unsafe { libc::setsid() } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 프로세스 그룹 `pgid` 전체에 SIGKILL 을 보낸다. 그룹이 없으면 `ESRCH` 오류다(판정은 부르는 쪽).
pub fn killpg_sigkill(pgid: u32) -> io::Result<()> {
    let pgid = libc::pid_t::try_from(pgid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: killpg 는 값 인자만 받는다.
    if unsafe { libc::killpg(pgid, libc::SIGKILL) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 이 프로세스의 번호 한 줄을 기술자 `fd` 에 쓴다. fork 와 exec 사이에서 부르므로 메모리를 잡지 않는다.
pub fn write_own_pid(fd: std::os::fd::RawFd) -> io::Result<()> {
    // SAFETY: getpid 는 인자가 없고 실패하지 않는다.
    let mut left = unsafe { libc::getpid() };
    let mut line = [b'\n'; 12];
    let mut at = line.len() - 1;
    while left > 0 {
        at -= 1;
        line[at] = b'0' + (left % 10) as u8;
        left /= 10;
    }
    let line = &line[at..];
    // SAFETY: line 은 이 함수의 지역 값이다. 한 줄은 파이프의 원자 쓰기 한도보다 짧아 나뉘지 않는다.
    if unsafe { libc::write(fd, line.as_ptr().cast(), line.len()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 자식 `pid` 가 끝났는가. 거두지 않으므로 그 번호와 묶음 번호는 아직 다른 프로세스에 다시 쓰이지 않는다.
pub fn has_exited(pid: u32) -> io::Result<bool> {
    // SAFETY: siginfo_t 는 0 이 빈 값인 C 구조체다.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: info 는 이 함수의 지역 값이다.
    if unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // 끝난 자식이 없으면 구조체는 0 그대로다.
    Ok(info.si_signo != 0)
}

/// 신호 0 으로 `pid` 가 있는지만 묻는다(Python `os.kill(pid, 0)`). 판정은 부르는 쪽이 오류 번호로 한다.
pub fn kill_probe(pid: libc::pid_t) -> io::Result<()> {
    // SAFETY: kill 은 값 인자만 받고 신호 0 은 아무것도 보내지 않는다.
    if unsafe { libc::kill(pid, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 폴더에 쓰고 들어갈 수 있는가(실제 사용자가 아니라 지금 권한으로 묻는다).
pub fn access_write_dir(path: &Path) -> io::Result<()> {
    let name = c_name(path.as_os_str())?;
    // SAFETY: `name` 은 부르는 동안 살아 있는 NUL 로 끝나는 글이다.
    match unsafe { libc::faccessat(libc::AT_FDCWD, name.as_ptr(), libc::W_OK | libc::X_OK, libc::AT_EACCESS) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// 권한 없음(`kill` 의 EPERM — 프로세스는 있다).
pub const EPERM: i32 = libc::EPERM;

/// 시험용: 그 pid 의 자식을 이 프로세스가 먼저 거둔다(std `Child` 밖 경로, 상태 읽기 실패 재현).
#[cfg(test)]
pub(crate) fn reap_for_test(pid: u32) -> io::Result<()> {
    let pid = libc::pid_t::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut status: libc::c_int = 0;
    // SAFETY: 지역 정수 포인터를 넘긴다.
    if unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// SIGINT 가 왔다는 깃발. 처리기는 이 값을 세우기만 한다(비동기 신호 안전).
static SIGINT_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn on_sigint(_signal: libc::c_int) {
    SIGINT_FLAG.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// 앞 SIGINT 처리기(되돌릴 때 쓴다).
pub struct SavedSigint(libc::sigaction);

/// SIGINT 처리기를 깃발 세우기로 바꾸고 앞 처리기를 돌려준다. 깃발은 내린다. 읽기·쓰기는 다시 돈다(`SA_RESTART`).
pub fn install_sigint_flag() -> io::Result<SavedSigint> {
    SIGINT_FLAG.store(false, std::sync::atomic::Ordering::SeqCst);
    // SAFETY: sigaction 은 C 구조체라 0 바이트가 빈 값이다. 처리기 주소는 'static 함수이고 두 포인터는 지역 값을 가리킨다.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_sigint as extern "C" fn(libc::c_int) as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        let mut previous: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(libc::SIGINT, &action, &mut previous) < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(SavedSigint(previous))
    }
}

/// 앞 SIGINT 처리기를 되돌린다.
pub fn restore_sigint(saved: &SavedSigint) -> io::Result<()> {
    // SAFETY: saved 는 install_sigint_flag 가 받은 앞 처리기다.
    if unsafe { libc::sigaction(libc::SIGINT, &saved.0, std::ptr::null_mut()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 처리기를 건 뒤 SIGINT 가 왔는가.
pub fn sigint_raised() -> bool {
    SIGINT_FLAG.load(std::sync::atomic::Ordering::SeqCst)
}

// ── 폴더 기술자 기준 지우기 (R4-06) ─────────────────────────────────────────

/// 이름이 없다·성분이 폴더가 아니다·접근 거부·권한 없음(지우기·권한 풀기 판정의 번호).
pub const ENOENT: i32 = libc::ENOENT;
pub const EACCES: i32 = libc::EACCES;
/// 마지막 성분이 링크면 열지 않는다(`open` 깃발).
pub const O_NOFOLLOW: i32 = libc::O_NOFOLLOW;

/// 항목 하나의 (장치, inode, 형식·권한 비트). 링크를 따라가지 않고 본 값이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryStat {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
}

impl EntryStat {
    fn of(raw: &libc::stat) -> EntryStat {
        // dev_t·ino_t·mode_t 의 폭은 OS 마다 다르다(macOS dev_t 는 i32). 값 비교만 하므로 넓은 꼴로 옮긴다.
        #[allow(clippy::unnecessary_cast)]
        EntryStat { dev: raw.st_dev as u64, ino: raw.st_ino as u64, mode: raw.st_mode as u32 }
    }

    pub fn is_dir(&self) -> bool {
        self.mode & (libc::S_IFMT as u32) == libc::S_IFDIR as u32
    }

    pub fn is_symlink(&self) -> bool {
        self.mode & (libc::S_IFMT as u32) == libc::S_IFLNK as u32
    }

    pub fn is_regular(&self) -> bool {
        self.mode & (libc::S_IFMT as u32) == libc::S_IFREG as u32
    }

    /// 권한 비트(`S_IMODE`).
    pub fn permissions(&self) -> u32 {
        self.mode & 0o7777
    }
}

/// `dir` 안 `name` 을 링크를 따라가지 않고 본다(`fstatat(…, AT_SYMLINK_NOFOLLOW)`).
pub fn stat_at_nofollow(dir: &OwnedFd, name: &OsStr) -> io::Result<EntryStat> {
    let name = c_name(name)?;
    // SAFETY: stat 은 C 구조체라 0 바이트가 빈 값이다. dir 는 살아 있는 기술자, name 은 NUL 로 끝나는 글이다.
    let mut raw: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(dir.as_raw_fd(), name.as_ptr(), &mut raw, libc::AT_SYMLINK_NOFOLLOW) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(EntryStat::of(&raw))
}

/// 열린 기술자가 가리키는 항목(`fstat`).
pub fn fstat_entry(fd: &OwnedFd) -> io::Result<EntryStat> {
    // SAFETY: stat 은 C 구조체라 0 바이트가 빈 값이다. fd 는 살아 있는 기술자다.
    let mut raw: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut raw) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(EntryStat::of(&raw))
}

/// 경로의 마지막 성분을 따라가지 않고 본다(`lstat`).
pub fn lstat_entry(path: &Path) -> io::Result<EntryStat> {
    let path = c_name(path.as_os_str())?;
    // SAFETY: stat 은 C 구조체라 0 바이트가 빈 값이다. path 는 NUL 로 끝나는 글이다.
    let mut raw: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::lstat(path.as_ptr(), &mut raw) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(EntryStat::of(&raw))
}

/// `dir` 안 `name` 을 지운다(`unlinkat`). `directory` 면 빈 폴더 지우기(`AT_REMOVEDIR`).
pub fn unlink_at(dir: &OwnedFd, name: &OsStr, directory: bool) -> io::Result<()> {
    let name = c_name(name)?;
    let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: dir 는 살아 있는 기술자, name 은 NUL 로 끝나는 글이다.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `dir` 안 `name` 의 권한을 링크를 따라가지 않고 바꾼다. 링크면 `EOPNOTSUPP` 로 거절한다. Linux 는 `fchmodat(…, AT_SYMLINK_NOFOLLOW)`
/// 를 부르지 않는다: glibc 2.31(Ubuntu 20.04)은 그 깃발을 시스템 호출 없이 `ENOTSUP` 로 거절한다. 대신 glibc 2.32 이상과 musl 이 그
/// 깃발을 받을 때 안에서 하는 길(`O_PATH | O_NOFOLLOW` 로 연 항목을 `/proc/self/fd/<fd>` 로 바꾸기)을 직접 간다.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn chmod_at_nofollow(dir: &OwnedFd, name: &OsStr, mode: u32) -> io::Result<()> {
    let name = c_name(name)?;
    // SAFETY: dir 는 살아 있는 기술자, name 은 NUL 로 끝나는 글이다.
    let entry = owned(unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC) })?;
    if fstat_entry(&entry)?.is_symlink() {
        return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP));
    }
    let proc_path = c_name(OsStr::new(&format!("/proc/self/fd/{}", entry.as_raw_fd())))?;
    // SAFETY: proc_path 는 NUL 로 끝나는 글이다. 가리키는 항목은 entry 가 열어 둔 것이다.
    if unsafe { libc::chmod(proc_path.as_ptr(), mode as libc::mode_t) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `dir` 안 `name` 의 권한을 링크를 따라가지 않고 바꾼다(`fchmodat(…, AT_SYMLINK_NOFOLLOW)`). 링크에는 커널·C 라이브러리가 거절한다.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn chmod_at_nofollow(dir: &OwnedFd, name: &OsStr, mode: u32) -> io::Result<()> {
    let name = c_name(name)?;
    // SAFETY: dir 는 살아 있는 기술자, name 은 NUL 로 끝나는 글이다.
    if unsafe { libc::fchmodat(dir.as_raw_fd(), name.as_ptr(), mode as libc::mode_t, libc::AT_SYMLINK_NOFOLLOW) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 이 스레드의 `errno` 자리(readdir 의 끝과 오류를 가르려고 0 으로 둔다).
fn errno_location() -> *mut libc::c_int {
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "emscripten", target_os = "redox"))]
    // SAFETY: 이 스레드의 errno 주소를 돌려주는 함수다.
    unsafe {
        libc::__errno_location()
    }
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "dragonfly"))]
    // SAFETY: 같다.
    unsafe {
        libc::__error()
    }
    #[cfg(any(target_os = "netbsd", target_os = "openbsd"))]
    // SAFETY: 같다.
    unsafe {
        libc::__errno()
    }
}

/// 열린 폴더 기술자의 항목 이름(`.`·`..` 뺌). 기술자를 복제해 `fdopendir` 로 읽고 닫는다(원래 기술자는 그대로).
pub fn read_dir_names(dir: &OwnedFd) -> io::Result<Vec<std::ffi::OsString>> {
    use std::os::unix::ffi::OsStringExt;
    // SAFETY: dir 는 살아 있는 기술자다. 복제는 새 기술자를 주고 fdopendir 가 그것을 가져간다.
    let copy = unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: copy 는 방금 받은 열린 기술자다. 성공하면 stream 이 그것을 소유한다.
    let stream = unsafe { libc::fdopendir(copy) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: fdopendir 가 실패하면 copy 는 아직 이 함수 것이다.
        unsafe { libc::close(copy) };
        return Err(error);
    }
    let mut names = Vec::new();
    let outcome = loop {
        // SAFETY: errno 자리는 이 스레드 것이다. stream 은 살아 있는 폴더 흐름이다.
        let entry = unsafe {
            *errno_location() = 0;
            libc::readdir(stream)
        };
        if entry.is_null() {
            let code = io::Error::last_os_error().raw_os_error().unwrap_or(0);
            break if code == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(code)) };
        }
        // SAFETY: readdir 가 준 항목의 d_name 은 NUL 로 끝나는 글이고 다음 readdir 전까지 살아 있다.
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes().to_vec();
        if name != b"." && name != b".." {
            names.push(std::ffi::OsString::from_vec(name));
        }
    };
    // SAFETY: stream 은 fdopendir 가 준 값이고 한 번만 닫는다. 읽기 전용 흐름이라 닫기 실패로 잃을 것이 없다.
    unsafe { libc::closedir(stream) };
    outcome.map(|()| names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    /// 현재 사용자의 항목은 있고(시험을 도는 사용자), 없는 이름·NUL 이 든 이름은 None 이다. 같은 이름으로 다시 찾으면 같은 홈이다.
    #[test]
    fn passwd_lookups() {
        let current = passwd_home_of_current_user().unwrap();
        assert!(current.as_ref().is_some_and(|home| !home.is_empty()), "{current:?}");
        assert_eq!(passwd_home_by_name(OsStr::new("pm-no-such-user-t1111")).unwrap(), None);
        assert_eq!(passwd_home_by_name(OsStr::new("a\0b")).unwrap(), None);
        // SAFETY: getuid·getpwuid 는 시험 안에서만 부른다(다른 스레드가 같은 정적 자리를 쓰지 않는 읽기).
        let name = unsafe {
            let entry = libc::getpwuid(libc::getuid());
            assert!(!entry.is_null());
            std::ffi::CStr::from_ptr((*entry).pw_name).to_bytes().to_vec()
        };
        assert_eq!(passwd_home_by_name(OsStr::from_bytes(&name)).unwrap(), current);
    }

    /// 상수는 이 대상의 OS 가 실제로 내는 번호다(고리 링크 열기가 `ELOOP`, 있는 이름 만들기가 `EEXIST`, 폴더 아닌 성분이
    /// `ENOTDIR`). Linux x86_64·aarch64 에서는 40·17·20 이다.
    #[test]
    fn constants_are_what_this_os_returns() {
        let d = TempDir::new();
        let looped = d.path().join("loop");
        std::os::unix::fs::symlink(&looped, &looped).unwrap();
        assert_eq!(std::fs::metadata(&looped).unwrap_err().raw_os_error(), Some(ELOOP));
        std::fs::write(d.path().join("file"), "x").unwrap();
        let root = open_dir(d.path()).unwrap();
        let exists = create_new_file_at(&root, OsStr::new("file"), 0o644).unwrap_err();
        assert_eq!(exists.raw_os_error(), Some(libc::EEXIST));
        assert_eq!(open_dir_at(&root, OsStr::new("file")).unwrap_err().raw_os_error(), Some(ENOTDIR));
        // `O_DIRECTORY | O_NOFOLLOW` 가 만난 링크는 Linux 가 ENOTDIR, 그 밖은 ELOOP 또는 EMLINK(일부 BSD)다. 셋 다 거절 사유 표에 있다.
        let link = open_dir_at(&root, OsStr::new("loop")).unwrap_err().raw_os_error();
        assert!([Some(ENOTDIR), Some(ELOOP), Some(EMLINK)].contains(&link), "{link:?}");
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
        assert_eq!((ELOOP, libc::EEXIST, ENOTDIR, EMLINK, ENXIO), (40, 17, 20, 31, 6));
    }

    /// Linux·Android 갈래는 링크를 따라가지 않는다: 링크 이름에는 `EOPNOTSUPP` 로 거절하고 링크가 가리키는 파일의 권한은 그대로다.
    /// 링크가 아닌 항목은 권한을 바꾼다. 다른 Unix 의 `fchmodat` 는 링크 자체의 권한을 바꿀 수 있어 이 갈래만 본다.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn chmod_at_nofollow_leaves_a_symlink_target_alone() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new();
        let target = d.path().join("target");
        std::fs::write(&target, "x").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, d.path().join("link")).unwrap();
        let mode_of_target = || std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        let root = open_dir(d.path()).unwrap();
        let refused = chmod_at_nofollow(&root, OsStr::new("link"), 0o777).unwrap_err();
        assert_eq!(refused.raw_os_error(), Some(libc::EOPNOTSUPP));
        assert_eq!(mode_of_target(), 0o600);
        chmod_at_nofollow(&root, OsStr::new("target"), 0o640).unwrap();
        assert_eq!(mode_of_target(), 0o640);
    }
}
