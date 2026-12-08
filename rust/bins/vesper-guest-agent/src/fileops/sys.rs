//! Thin `*at` syscall wrappers. Errors are the raw errno so callers can build
//! Go's error values from them; every call retries on EINTR as Go's
//! `ignoringEINTR` does.

use std::ffi::{CString, OsString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStringExt;

pub type Errno = i32;

fn errno() -> Errno {
    std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}

/// A path for a syscall. Go's `syscall.BytePtrFromString` rejects an interior
/// NUL with EINVAL, and so does this.
pub fn cstr(s: &str) -> Result<CString, Errno> {
    CString::new(s).map_err(|_| libc::EINVAL)
}

fn retry<T: PartialEq + Copy>(fail: T, mut call: impl FnMut() -> T) -> Result<T, Errno> {
    loop {
        let r = call();
        if r != fail {
            return Ok(r);
        }
        let e = errno();
        if e != libc::EINTR {
            return Err(e);
        }
    }
}

pub fn openat(dirfd: RawFd, name: &str, flags: libc::c_int, mode: u32) -> Result<OwnedFd, Errno> {
    let c = cstr(name)?;
    // `mode` is passed through as Go's unix.Openat passes its uint32; the
    // kernel keeps only the permission bits.
    let fd = retry(-1, || unsafe {
        libc::openat(dirfd, c.as_ptr(), flags, mode as libc::c_uint)
    })?;
    // SAFETY: openat returned a fresh descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

pub fn readlinkat(dirfd: RawFd, name: &str) -> Result<String, Errno> {
    let c = cstr(name)?;
    let mut len = 128usize;
    loop {
        let mut buf = vec![0u8; len];
        let n = retry(-1, || unsafe {
            libc::readlinkat(dirfd, c.as_ptr(), buf.as_mut_ptr().cast(), buf.len())
        })?;
        let n = usize::try_from(n).unwrap_or(0);
        if n < len {
            buf.truncate(n);
            return Ok(String::from_utf8_lossy(&buf).into_owned());
        }
        len *= 2;
    }
}

pub fn unlinkat(dirfd: RawFd, name: &str, flags: libc::c_int) -> Result<(), Errno> {
    let c = cstr(name)?;
    retry(-1, || unsafe { libc::unlinkat(dirfd, c.as_ptr(), flags) }).map(drop)
}

pub fn mkdirat(dirfd: RawFd, name: &str, mode: libc::mode_t) -> Result<(), Errno> {
    let c = cstr(name)?;
    retry(-1, || unsafe { libc::mkdirat(dirfd, c.as_ptr(), mode) }).map(drop)
}

pub fn fstatat(dirfd: RawFd, name: &str, flags: libc::c_int) -> Result<libc::stat, Errno> {
    let c = cstr(name)?;
    // SAFETY: an all-zero `stat` is a valid value for the kernel to overwrite.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    retry(-1, || unsafe {
        libc::fstatat(dirfd, c.as_ptr(), &mut st, flags)
    })?;
    Ok(st)
}

pub fn fstat(fd: RawFd) -> Result<libc::stat, Errno> {
    // SAFETY: as in fstatat.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    retry(-1, || unsafe { libc::fstat(fd, &mut st) })?;
    Ok(st)
}

pub fn fchown(fd: RawFd, uid: i64, gid: i64) -> Result<(), Errno> {
    // Go passes ints through to the syscall; -1 means "unchanged".
    retry(-1, || unsafe {
        libc::fchown(fd, uid as libc::uid_t, gid as libc::gid_t)
    })
    .map(drop)
}

pub fn lchown(path: &str, uid: i64, gid: i64) -> Result<(), Errno> {
    let c = cstr(path)?;
    retry(-1, || unsafe {
        libc::lchown(c.as_ptr(), uid as libc::uid_t, gid as libc::gid_t)
    })
    .map(drop)
}

pub fn fchmod(fd: RawFd, mode: libc::mode_t) -> Result<(), Errno> {
    retry(-1, || unsafe { libc::fchmod(fd, mode) }).map(drop)
}

/// Closes `fd`, reporting the error Go's `File.Close` would.
pub fn close(fd: OwnedFd) -> Result<(), Errno> {
    use std::os::fd::IntoRawFd;
    let raw = fd.into_raw_fd();
    // No EINTR retry: on Linux the descriptor is gone even when close fails.
    if unsafe { libc::close(raw) } == 0 {
        Ok(())
    } else {
        Err(errno())
    }
}

pub fn is_dir(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFDIR
}

pub fn is_symlink(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFLNK
}

pub fn is_regular(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFREG
}

/// The names in directory `fd` (without "." and ".."), like Go's
/// `File.Readdirnames(-1)`.
pub fn read_dir_names(fd: &OwnedFd) -> Result<Vec<OsString>, Errno> {
    // fdopendir takes ownership of its descriptor, so give it a duplicate.
    let dup = retry(-1, || unsafe {
        libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0)
    })?;
    let dir = unsafe { libc::fdopendir(dup) };
    if dir.is_null() {
        let e = errno();
        unsafe { libc::close(dup) };
        return Err(e);
    }
    let mut names = Vec::new();
    let result = loop {
        // readdir reports errors only through errno, so clear it first.
        unsafe { *errno_location() = 0 };
        let ent = unsafe { libc::readdir(dir) };
        if ent.is_null() {
            let e = errno_raw();
            break if e == 0 { Ok(()) } else { Err(e) };
        }
        // SAFETY: readdir returned a valid entry whose d_name is NUL-terminated.
        let name = unsafe { std::ffi::CStr::from_ptr((*ent).d_name.as_ptr()) };
        let bytes = name.to_bytes();
        if bytes != b"." && bytes != b".." {
            names.push(OsString::from_vec(bytes.to_vec()));
        }
    };
    unsafe { libc::closedir(dir) };
    result.map(|()| names)
}

fn errno_raw() -> Errno {
    unsafe { *errno_location() }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
unsafe fn errno_location() -> *mut libc::c_int {
    unsafe { libc::__errno_location() }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
unsafe fn errno_location() -> *mut libc::c_int {
    unsafe { libc::__error() }
}
