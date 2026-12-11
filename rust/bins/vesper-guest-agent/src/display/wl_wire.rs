//! Minimal pure-Rust Wayland wire protocol codec and Unix socket transport
//! with `SCM_RIGHTS` file-descriptor passing.
//!
//! Implementing the Wayland wire format directly avoids linking `libwayland-client`
//! so `vesper-guest-agent` stays a 100% static musl ELF inside microVMs.

use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// Wayland wire message header size: `[object_id u32 LE][(size << 16 | opcode) u32 LE]`.
pub const WL_HEADER_SIZE: usize = 8;

/// Maximum Wayland wire message length we accept (64 KiB; protocol u16 limit is 65535).
pub const MAX_WL_MSG_SIZE: usize = 65535;

/// Maximum number of file descriptors received in a single `recvmsg` ancillary buffer.
const MAX_SCM_FDS: usize = 16;

/// One decoded or ready-to-send Wayland wire message.
#[derive(Debug)]
pub struct WlMsg {
    pub object_id: u32,
    pub opcode: u16,
    pub payload: Vec<u8>,
    pub fds: Vec<OwnedFd>,
}

/// Encodes Wayland wire message arguments (32-bit little-endian aligned).
#[derive(Debug, Default)]
pub struct WlBuilder {
    payload: Vec<u8>,
    fds: Vec<OwnedFd>,
}

impl WlBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put_u32(mut self, v: u32) -> Self {
        self.payload.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn put_i32(mut self, v: i32) -> Self {
        self.payload.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// Wayland `wl_fixed_t` (24.8 signed fixed-point).
    pub fn put_fixed(self, v: f64) -> Self {
        let scaled = (v * 256.0).round();
        let clamped = scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        self.put_i32(clamped)
    }

    /// Wayland NUL-terminated string prefixed with u32 byte length (including NUL)
    /// and zero-padded to a 4-byte boundary.
    pub fn put_str(mut self, s: &str) -> Self {
        let bytes = s.as_bytes();
        let len_with_nul = u32::try_from(bytes.len().saturating_add(1)).unwrap_or(u32::MAX);
        self.payload.extend_from_slice(&len_with_nul.to_le_bytes());
        self.payload.extend_from_slice(bytes);
        self.payload.push(0);
        while !self.payload.len().is_multiple_of(4) {
            self.payload.push(0);
        }
        self
    }

    /// Wayland byte array prefixed with u32 length and zero-padded to 4 bytes.
    pub fn put_array(mut self, data: &[u8]) -> Self {
        let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
        self.payload.extend_from_slice(&len.to_le_bytes());
        self.payload.extend_from_slice(data);
        while !self.payload.len().is_multiple_of(4) {
            self.payload.push(0);
        }
        self
    }

    pub fn put_fd(mut self, fd: OwnedFd) -> Self {
        self.fds.push(fd);
        self
    }

    pub fn finish(self, object_id: u32, opcode: u16) -> WlMsg {
        WlMsg {
            object_id,
            opcode,
            payload: self.payload,
            fds: self.fds,
        }
    }
}

/// Zero-panic typed reader over a Wayland message payload + attached FDs.
pub struct WlReader<'a> {
    data: &'a [u8],
    pos: usize,
    fds: VecDeque<OwnedFd>,
}

impl<'a> WlReader<'a> {
    pub fn new(msg: &'a mut WlMsg) -> Self {
        let fds = msg.fds.drain(..).collect();
        Self {
            data: &msg.payload,
            pos: 0,
            fds,
        }
    }

    pub fn u32(&mut self) -> io::Result<u32> {
        let end = self.pos.saturating_add(4);
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "wl: truncated u32"))?;
        self.pos = end;
        Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    pub fn i32(&mut self) -> io::Result<i32> {
        self.u32().map(|v| v as i32)
    }

    pub fn str(&mut self) -> io::Result<String> {
        let len = self.u32()? as usize;
        if len == 0 {
            return Ok(String::new());
        }
        let padded = (len + 3) & !3;
        let end = self.pos.saturating_add(padded);
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "wl: truncated str"))?;
        self.pos = end;
        let text = &slice[..len.saturating_sub(1)];
        String::from_utf8(text.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "wl: invalid utf-8 str"))
    }

    pub fn array(&mut self) -> io::Result<Vec<u8>> {
        let len = self.u32()? as usize;
        let padded = (len + 3) & !3;
        let end = self.pos.saturating_add(padded);
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "wl: truncated array"))?;
        self.pos = end;
        Ok(slice[..len].to_vec())
    }

    pub fn take_fd(&mut self) -> io::Result<OwnedFd> {
        self.fds
            .pop_front()
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "wl: missing fd"))
    }

    pub fn into_remaining_fds(self) -> Vec<OwnedFd> {
        self.fds.into_iter().collect()
    }
}

/// Blocking Unix socket connection speaking Wayland's binary wire protocol
/// (including `SCM_RIGHTS` fd ancillary messages).
pub struct WlConn {
    stream: UnixStream,
    read_buf: VecDeque<u8>,
    read_fds: VecDeque<OwnedFd>,
    next_id: u32,
}

impl WlConn {
    /// Connects to a Wayland compositor Unix socket at `path`.
    pub fn connect(path: &Path) -> io::Result<Self> {
        let stream = UnixStream::connect(path)?;
        Self::from_stream(stream)
    }

    /// Wraps an already-connected Unix stream (used by tests with `UnixStream::pair`).
    pub fn from_stream(stream: UnixStream) -> io::Result<Self> {
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        Ok(Self {
            stream,
            read_buf: VecDeque::with_capacity(4096),
            read_fds: VecDeque::new(),
            // Object ID 1 is reserved for `wl_display`.
            next_id: 2,
        })
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }

    /// Allocates the next client-side Wayland object ID (`>= 2`).
    pub fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// Sends one Wayland wire message (and any attached file descriptors via `SCM_RIGHTS`).
    pub fn send(&mut self, msg: &WlMsg) -> io::Result<()> {
        let total = WL_HEADER_SIZE + msg.payload.len();
        if total > MAX_WL_MSG_SIZE || !total.is_multiple_of(4) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("wl: invalid message size {total}"),
            ));
        }
        let mut wire = Vec::with_capacity(total);
        wire.extend_from_slice(&msg.object_id.to_le_bytes());
        let word = ((total as u32) << 16) | u32::from(msg.opcode);
        wire.extend_from_slice(&word.to_le_bytes());
        wire.extend_from_slice(&msg.payload);

        let raw_fds: Vec<RawFd> = msg.fds.iter().map(AsRawFd::as_raw_fd).collect();
        send_with_fds(self.stream.as_raw_fd(), &wire, &raw_fds)
    }

    /// Reads the next complete Wayland message from the socket, preserving any
    /// attached file descriptors in `msg.fds` (only consumed when the caller reads an fd arg).
    pub fn recv(&mut self) -> io::Result<WlMsg> {
        while self.read_buf.len() < WL_HEADER_SIZE {
            self.fill_read_buf()?;
        }
        let mut hdr = [0u8; WL_HEADER_SIZE];
        for (i, slot) in hdr.iter_mut().enumerate() {
            *slot = self.read_buf.pop_front().unwrap_or(0);
            let _ = i;
        }
        let object_id = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let word = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let opcode = (word & 0xFFFF) as u16;
        let size = (word >> 16) as usize;
        if size < WL_HEADER_SIZE || !size.is_multiple_of(4) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("wl: corrupt frame size {size}"),
            ));
        }
        let payload_len = size - WL_HEADER_SIZE;
        while self.read_buf.len() < payload_len {
            self.fill_read_buf()?;
        }
        let mut payload = Vec::with_capacity(payload_len);
        for _ in 0..payload_len {
            payload.push(self.read_buf.pop_front().unwrap_or(0));
        }
        // Attach queued FDs; callers that don't consume them shouldn't lose them
        // for subsequent messages, so only drain if there are FDs waiting AND
        // return unused ones via `put_back_fds` if needed. For simplicity we hand
        // out the queue and provide `reclaim_fds`.
        let fds = self.read_fds.drain(..).collect();
        Ok(WlMsg {
            object_id,
            opcode,
            payload,
            fds,
        })
    }

    /// Returns any unconsumed file descriptors back to the front of the receive queue
    /// (needed when a single `recvmsg` coalesced an fd-bearing message with earlier ones).
    pub fn reclaim_fds(&mut self, mut unused: Vec<OwnedFd>) {
        while let Some(fd) = unused.pop() {
            self.read_fds.push_front(fd);
        }
    }

    /// Returns `true` if `read_buf` already holds at least one complete Wayland wire message.
    pub fn has_buffered_msg(&self) -> bool {
        matches!(self.complete_msg_len(), Ok(Some(_)))
    }

    fn complete_msg_len(&self) -> io::Result<Option<usize>> {
        if self.read_buf.len() < WL_HEADER_SIZE {
            return Ok(None);
        }
        let word = u32::from_le_bytes([
            self.read_buf[4],
            self.read_buf[5],
            self.read_buf[6],
            self.read_buf[7],
        ]);
        let size = (word >> 16) as usize;
        if size < WL_HEADER_SIZE || !size.is_multiple_of(4) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("wl: corrupt frame size {size}"),
            ));
        }
        if self.read_buf.len() >= size {
            Ok(Some(size))
        } else {
            Ok(None)
        }
    }

    fn poll_readable(&self, timeout: Duration) -> io::Result<bool> {
        let timeout_ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
        let mut pfd = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            // SAFETY: `pfd` points to a valid single `pollfd` struct for the duration of `poll`.
            let rc = unsafe { libc::poll(&raw mut pfd, 1, timeout_ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            return Ok(
                rc > 0 && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0
            );
        }
    }

    /// Tries to receive one complete message within `timeout` using `poll(2)`;
    /// returns `Ok(None)` if no complete message arrives before `timeout` elapses.
    pub fn try_recv(&mut self, timeout: Duration) -> io::Result<Option<WlMsg>> {
        if self.complete_msg_len()?.is_some() {
            return self.recv().map(Some);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if !self.poll_readable(rem)? {
                return Ok(None);
            }
            match self.fill_read_buf() {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(e) => return Err(e),
            }
            if self.complete_msg_len()?.is_some() {
                return self.recv().map(Some);
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    fn fill_read_buf(&mut self) -> io::Result<()> {
        let mut tmp = [0u8; 4096];
        let (n, fds) = recv_with_fds(self.stream.as_raw_fd(), &mut tmp)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "wl: compositor closed connection",
            ));
        }
        self.read_buf.extend(&tmp[..n]);
        self.read_fds.extend(fds);
        Ok(())
    }
}

fn send_with_fds(sock: RawFd, mut data: &[u8], fds: &[RawFd]) -> io::Result<()> {
    let mut fds_sent = fds.is_empty();
    while !data.is_empty() {
        let mut iov = libc::iovec {
            iov_base: data.as_ptr().cast_mut().cast(),
            iov_len: data.len(),
        };
        // Control buffer sized for up to MAX_SCM_FDS file descriptors.
        let cmsg_space = unsafe {
            libc::CMSG_SPACE((std::mem::size_of::<RawFd>() * MAX_SCM_FDS) as libc::c_uint) as usize
        };
        let mut cmsg_buf = vec![0u8; cmsg_space];

        // SAFETY: zeroed msghdr is valid on Linux and Darwin.
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &raw mut iov;
        msg.msg_iovlen = 1;

        if !fds_sent {
            let fd_bytes = std::mem::size_of_val(fds);
            let space_needed = unsafe { libc::CMSG_SPACE(fd_bytes as libc::c_uint) as usize };
            if space_needed > cmsg_buf.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "wl: too many fds in single message",
                ));
            }
            msg.msg_control = cmsg_buf.as_mut_ptr().cast();
            msg.msg_controllen = space_needed as _;
            // SAFETY: cmsg_buf has space_needed bytes and msg_control is aligned.
            unsafe {
                let cmsg = libc::CMSG_FIRSTHDR(&raw const msg);
                if !cmsg.is_null() {
                    (*cmsg).cmsg_level = libc::SOL_SOCKET;
                    (*cmsg).cmsg_type = libc::SCM_RIGHTS;
                    (*cmsg).cmsg_len = libc::CMSG_LEN(fd_bytes as libc::c_uint) as _;
                    std::ptr::copy_nonoverlapping(
                        fds.as_ptr().cast::<u8>(),
                        libc::CMSG_DATA(cmsg),
                        fd_bytes,
                    );
                }
            }
        }

        let flags = {
            #[cfg(target_os = "linux")]
            {
                libc::MSG_NOSIGNAL
            }
            #[cfg(not(target_os = "linux"))]
            {
                0
            }
        };
        // SAFETY: `sock` is a live Unix socket and `msg` points to live buffers.
        let n = unsafe { libc::sendmsg(sock, &raw const msg, flags) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        fds_sent = true;
        data = &data[n as usize..];
    }
    Ok(())
}

fn recv_with_fds(sock: RawFd, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };
    let cmsg_space = unsafe {
        libc::CMSG_SPACE((std::mem::size_of::<RawFd>() * MAX_SCM_FDS) as libc::c_uint) as usize
    };
    let mut cmsg_buf = vec![0u8; cmsg_space];

    loop {
        // SAFETY: zeroed msghdr is valid on Linux and Darwin.
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &raw mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsg_buf.as_mut_ptr().cast();
        msg.msg_controllen = cmsg_buf.len() as _;

        let flags = {
            #[cfg(target_os = "linux")]
            {
                libc::MSG_CMSG_CLOEXEC
            }
            #[cfg(not(target_os = "linux"))]
            {
                0
            }
        };
        // SAFETY: `sock` is a live Unix socket and buffers stay valid for the call.
        let n = unsafe { libc::recvmsg(sock, &raw mut msg, flags) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }

        let mut fds = Vec::new();
        // SAFETY: walking kernel-populated cmsg headers within `cmsg_buf`.
        unsafe {
            let mut cmsg = libc::CMSG_FIRSTHDR(&raw const msg);
            while !cmsg.is_null() {
                if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                    let hdr_len = libc::CMSG_LEN(0) as usize;
                    let cmsg_len = (*cmsg).cmsg_len as usize;
                    if cmsg_len > hdr_len {
                        let data_len = cmsg_len - hdr_len;
                        let count = data_len / std::mem::size_of::<RawFd>();
                        let ptr = libc::CMSG_DATA(cmsg);
                        for i in 0..count {
                            let mut raw_fd: RawFd = -1;
                            std::ptr::copy_nonoverlapping(
                                ptr.add(i * std::mem::size_of::<RawFd>()),
                                (&raw mut raw_fd).cast::<u8>(),
                                std::mem::size_of::<RawFd>(),
                            );
                            if raw_fd >= 0 {
                                #[cfg(not(target_os = "linux"))]
                                {
                                    let fl = libc::fcntl(raw_fd, libc::F_GETFD);
                                    if fl >= 0 {
                                        let _ = libc::fcntl(
                                            raw_fd,
                                            libc::F_SETFD,
                                            fl | libc::FD_CLOEXEC,
                                        );
                                    }
                                }
                                fds.push(OwnedFd::from_raw_fd(raw_fd));
                            }
                        }
                    }
                }
                cmsg = libc::CMSG_NXTHDR(&raw const msg, cmsg);
            }
        }
        return Ok((n as usize, fds));
    }
}

/// Shared memory buffer backed by an anonymous `memfd` (Linux) or unlinked temp
/// file (non-Linux tests), mapped read/write for Wayland `wl_shm` pixel transfers.
pub struct ShmBuffer {
    fd: OwnedFd,
    ptr: *mut u8,
    len: usize,
}

// SAFETY: ShmBuffer exclusively owns its mapping and is only accessed behind `&mut self`
// on the display capture worker thread.
unsafe impl Send for ShmBuffer {}

impl ShmBuffer {
    /// Creates a zero-initialized shared memory buffer of `size` bytes.
    pub fn new(size: usize) -> io::Result<Self> {
        if size == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shm buffer size must be > 0",
            ));
        }
        let fd = create_anon_shm_fd(size)?;
        // SAFETY: `fd` is a valid sized file descriptor; mapping MAP_SHARED RW.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            fd,
            ptr: ptr.cast::<u8>(),
            len: size,
        })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `ptr` is valid for `len` bytes for the lifetime of `self`.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `ptr` is valid for `len` bytes and exclusively borrowed via `&mut self`.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    /// Duplicates the backing file descriptor so it can be sent to the compositor via `SCM_RIGHTS`.
    pub fn dup_fd(&self) -> io::Result<OwnedFd> {
        // SAFETY: `self.fd` is a valid open file descriptor.
        let raw = unsafe { libc::fcntl(self.fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a newly duplicated owned descriptor.
        Ok(unsafe { OwnedFd::from_raw_fd(raw) })
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            // SAFETY: `ptr` and `len` came from a successful `mmap` in `ShmBuffer::new`.
            unsafe {
                libc::munmap(self.ptr.cast(), self.len);
            }
        }
    }
}

/// Creates a cloexec anonymous file descriptor populated with `bytes` (e.g. XKB keymap).
pub fn create_sealed_memfd_from_bytes(bytes: &[u8]) -> io::Result<OwnedFd> {
    let mut shm = ShmBuffer::new(bytes.len().max(1))?;
    shm.as_mut_slice()[..bytes.len()].copy_from_slice(bytes);
    shm.dup_fd()
}

#[cfg(target_os = "linux")]
fn create_anon_shm_fd(size: usize) -> io::Result<OwnedFd> {
    let name = c"vesper-wl-shm";
    // SAFETY: `name` is a static NUL-terminated C string; MFD_CLOEXEC is valid on Linux >= 3.17.
    let raw = unsafe { libc::syscall(libc::SYS_memfd_create, name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a freshly created owned file descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(raw as RawFd) };
    let size_off = libc::off_t::try_from(size)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "shm size overflow"))?;
    // SAFETY: `fd` is a valid memfd descriptor.
    if unsafe { libc::ftruncate(fd.as_raw_fd(), size_off) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

#[cfg(not(target_os = "linux"))]
fn create_anon_shm_fd(size: usize) -> io::Result<OwnedFd> {
    use std::fs::OpenOptions;
    let path = std::env::temp_dir().join(format!(
        "vesper-wl-shm-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    let _ = std::fs::remove_file(&path);
    file.set_len(size as u64)?;
    Ok(OwnedFd::from(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn builder_and_reader_round_trip_with_padding() {
        let mut msg = WlBuilder::new()
            .put_u32(7)
            .put_i32(-42)
            .put_str("wl_shm")
            .put_array(&[1, 2, 3])
            .put_fixed(2.5)
            .finish(1, 0);

        let mut rd = WlReader::new(&mut msg);
        assert_eq!(rd.u32().unwrap(), 7);
        assert_eq!(rd.i32().unwrap(), -42);
        assert_eq!(rd.str().unwrap(), "wl_shm");
        assert_eq!(rd.array().unwrap(), vec![1, 2, 3]);
        assert_eq!(rd.i32().unwrap(), 640); // 2.5 * 256
    }

    #[test]
    fn unix_socket_passes_wire_frames_and_scm_rights_fds() {
        let (a, b) = UnixStream::pair().unwrap();
        let mut client = WlConn::from_stream(a).unwrap();
        let mut server = WlConn::from_stream(b).unwrap();

        let fd = create_sealed_memfd_from_bytes(b"hello-wayland-shm").unwrap();
        let msg = WlBuilder::new()
            .put_u32(99)
            .put_fd(fd)
            .put_str("test_pool")
            .finish(4, 0);
        client.send(&msg).unwrap();

        let mut got = server.recv().unwrap();
        assert_eq!((got.object_id, got.opcode), (4, 0));
        let mut rd = WlReader::new(&mut got);
        assert_eq!(rd.u32().unwrap(), 99);
        assert_eq!(rd.str().unwrap(), "test_pool");
        let got_fd = rd.take_fd().unwrap();
        let mut file = std::fs::File::from(got_fd);
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello-wayland-shm");
    }
}
