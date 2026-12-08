//! Pseudo-terminals for `tty` execs (pty_linux.go). Off Linux, TTY execs
//! fail as in init_other.go.

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(not(target_os = "linux"))]
pub use other::*;

#[cfg(not(target_os = "linux"))]
mod other {
    use std::os::fd::OwnedFd;

    use crate::fileops::goerr::OsError;

    /// A PTY master; it cannot exist off Linux.
    pub enum PtyMaster {}

    impl PtyMaster {
        pub async fn read(&self, _buf: &mut [u8]) -> std::io::Result<usize> {
            match *self {}
        }
        pub fn try_read_now(&self, _buf: &mut [u8]) -> Option<usize> {
            match *self {}
        }
        pub async fn write_all(&self, _data: &[u8]) -> std::io::Result<()> {
            match *self {}
        }
        pub fn resize(&self, _rows: u16, _cols: u16) -> std::io::Result<()> {
            match *self {}
        }
    }

    pub fn open_pty(_rows: u16, _cols: u16) -> Result<(PtyMaster, OwnedFd), OsError> {
        Err(OsError::msg("PTY is only implemented on Linux guest agent"))
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, OwnedFd};

    use tokio::io::unix::AsyncFd;

    use crate::fileops::goerr::OsError;
    use crate::fileops::sys;

    /// The master side of a PTY, readable and writable from async code.
    pub struct PtyMaster {
        fd: AsyncFd<File>,
    }

    /// `startPTY`'s setup: opens and unlocks a PTY pair sized `rows`x`cols`
    /// (when both are set). Returns the master and the slave for the child's
    /// stdio.
    pub fn open_pty(rows: u16, cols: u16) -> Result<(PtyMaster, OwnedFd), OsError> {
        let ptmx = sys::openat(
            libc::AT_FDCWD,
            "/dev/ptmx",
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0,
        )
        .map_err(|e| OsError::msg(format!("open /dev/ptmx: {}", OsError::Errno(e))))?;

        let unlock: libc::c_int = 0;
        // SAFETY: TIOCSPTLCK reads an int through the pointer.
        if unsafe { libc::ioctl(ptmx.as_raw_fd(), libc::TIOCSPTLCK, &unlock) } != 0 {
            return Err(OsError::msg(format!("unlock ptmx: {}", OsError::last())));
        }
        let mut pty_no: libc::c_int = 0;
        // SAFETY: TIOCGPTN writes an int through the pointer.
        if unsafe { libc::ioctl(ptmx.as_raw_fd(), libc::TIOCGPTN, &mut pty_no) } != 0 {
            return Err(OsError::msg(format!("tiocgptn: {}", OsError::last())));
        }
        let pts_path = format!("/dev/pts/{pty_no}");
        // O_NOCTTY: the agent (a session leader as PID 1) must not adopt the
        // turn's terminal as its own; the child claims it with TIOCSCTTY.
        let slave = sys::openat(
            libc::AT_FDCWD,
            &pts_path,
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
            0,
        )
        .map_err(|e| {
            let inner = OsError::path("open", pts_path.clone(), OsError::Errno(e));
            OsError::msg(format!("open {pts_path}: {inner}"))
        })?;

        let master = PtyMaster {
            fd: crate::vsock::register(File::from(ptmx))
                .map_err(|e| OsError::msg(format!("open /dev/ptmx: {}", OsError::from(e))))?,
        };
        if rows > 0 && cols > 0 {
            let _ = master.resize(rows, cols);
        }
        Ok((master, slave))
    }

    impl PtyMaster {
        /// Reads output; `Ok(0)` or EIO means every slave end is closed.
        pub async fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
            loop {
                let mut guard = self.fd.readable().await?;
                match guard.try_io(|f| (&mut f.get_ref()).read(buf)) {
                    Ok(r) => return r,
                    Err(_would_block) => continue,
                }
            }
        }

        /// Reads whatever output is buffered right now, without waiting.
        pub fn try_read_now(&self, buf: &mut [u8]) -> Option<usize> {
            match (&mut self.fd.get_ref()).read(buf) {
                Ok(n) if n > 0 => Some(n),
                _ => None,
            }
        }

        pub async fn write_all(&self, mut data: &[u8]) -> io::Result<()> {
            while !data.is_empty() {
                let mut guard = self.fd.writable().await?;
                match guard.try_io(|f| (&mut f.get_ref()).write(data)) {
                    Ok(Ok(n)) => data = &data[n..],
                    Ok(Err(e)) => return Err(e),
                    Err(_would_block) => continue,
                }
            }
            Ok(())
        }

        /// `resizePTY`.
        pub fn resize(&self, rows: u16, cols: u16) -> io::Result<()> {
            let ws = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            // SAFETY: TIOCSWINSZ reads a winsize through the pointer.
            if unsafe { libc::ioctl(self.fd.get_ref().as_raw_fd(), libc::TIOCSWINSZ, &ws) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}
