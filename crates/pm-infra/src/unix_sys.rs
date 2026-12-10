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
/// 이름이 이미 있다.
pub const EEXIST: i32 = libc::EEXIST;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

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
        assert_eq!(exists.raw_os_error(), Some(EEXIST));
        assert_eq!(open_dir_at(&root, OsStr::new("file")).unwrap_err().raw_os_error(), Some(ENOTDIR));
        // `O_DIRECTORY | O_NOFOLLOW` 가 만난 링크는 Linux 가 ENOTDIR, 그 밖은 ELOOP 또는 EMLINK(일부 BSD)다. 셋 다 거절 사유 표에 있다.
        let link = open_dir_at(&root, OsStr::new("loop")).unwrap_err().raw_os_error();
        assert!([Some(ENOTDIR), Some(ELOOP), Some(EMLINK)].contains(&link), "{link:?}");
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
        assert_eq!((ELOOP, EEXIST, ENOTDIR, EMLINK, ENXIO), (40, 17, 20, 31, 6));
    }
}
