//! One poll loop per session. Neither a child that stops reading nor a
//! descendant holding the slave open can block closing the window.
use super::{Shared, Status};
use anyhow::{Context, Result};
use portable_pty::MasterPty;
use rio_vt::performer::handler::Processor;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{fd::BorrowedFd, unix::net::UnixStream},
    sync::{Arc, mpsc::Receiver},
};

pub(super) fn nonblocking(master: &dyn MasterPty) -> Result<File> {
    let raw = master
        .as_raw_fd()
        .context("host terminal requires a Unix PTY")?;
    // SAFETY: portable-pty owns this open descriptor for the duration of
    // the borrow. Only the duplicate escapes this function.
    let fd = unsafe { BorrowedFd::borrow_raw(raw) }.try_clone_to_owned()?;
    fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK)?;
    Ok(File::from(fd))
}

pub(super) struct Child(pub Box<dyn portable_pty::Child + Send + Sync>);

impl Drop for Child {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub(super) fn run(
    mut child: Child,
    mut io: File,
    mut wake: UnixStream,
    queue: Receiver<Vec<u8>>,
    shared: Arc<Shared>,
) {
    let result = pump(&mut child, &mut io, &mut wake, &queue, &shared);
    drop(queue);
    drop(io);
    // Drop the final master before asking the child to exit, giving the
    // controlling terminal's foreground process group its hangup.
    shared.state.lock().unwrap().master.take();
    drop(child);
    let mut state = shared.state.lock().unwrap();
    state.status = result.unwrap_or_else(|err| Status::Failed(err.to_string()));
    state.changed();
    #[cfg(feature = "validation")]
    shared.changed.notify_all();
}

fn pump(
    child: &mut Child,
    io: &mut File,
    wake: &mut UnixStream,
    queue: &Receiver<Vec<u8>>,
    shared: &Shared,
) -> Result<Status> {
    let mut parser = Processor::default();
    let mut pending = Vec::new();
    let mut sent = 0;
    let mut eof = false;
    // The timeout only checks for a dead leader whose descendant kept
    // the PTY open. It never requests a draw or wakes the GPUI thread.
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: 250_000_000,
    };
    loop {
        if let Some(exit) = child.0.try_wait()? {
            // Keep trailing output without following an unrelated descendant forever.
            for _ in 0..64 {
                if !matches!(read_chunk(io, &mut parser, shared)?, ReadResult::Data) {
                    break;
                }
            }
            return Ok(Status::Exited {
                code: exit.exit_code(),
                signal: exit.signal().map(str::to_owned),
            });
        }
        if sent == pending.len()
            && let Ok(bytes) = queue.try_recv()
        {
            pending = bytes;
            sent = 0;
        }
        let mut interest = PollFlags::IN;
        if sent < pending.len() {
            interest |= PollFlags::OUT;
        }
        let mut fds = [
            PollFd::new(&*wake, PollFlags::IN),
            PollFd::new(&*io, interest),
        ];
        let count = if eof { 1 } else { 2 };
        match poll(&mut fds[..count], Some(&timeout)) {
            Err(rustix::io::Errno::INTR) => continue,
            Err(err) => return Err(err.into()),
            Ok(0) => continue,
            _ => {}
        }
        let (control, events) = (fds[0].revents(), fds[1].revents());
        if !control.is_empty() {
            let mut signals = [0; 256];
            match wake.read(&mut signals) {
                Ok(0) => return Ok(Status::Failed("terminal closed".into())),
                Err(e) if transient(&e) => continue,
                Err(e) => return Err(e.into()),
                _ => {}
            }
        }
        if events.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
            eof = matches!(read_chunk(io, &mut parser, shared)?, ReadResult::End);
        }
        if !eof && events.contains(PollFlags::OUT) && sent < pending.len() {
            match io.write(&pending[sent..]) {
                Ok(0) => anyhow::bail!("terminal input closed"),
                Ok(n) => sent += n,
                Err(e) if transient(&e) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

fn transient(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
    )
}

enum ReadResult {
    Data,
    End,
    Empty,
}
fn read_chunk(io: &mut File, parser: &mut Processor, shared: &Shared) -> Result<ReadResult> {
    let mut buf = [0; 16_384];
    match io.read(&mut buf) {
        Ok(0) => Ok(ReadResult::End),
        Ok(n) => {
            let mut state = shared.state.lock().unwrap();
            parser.advance(&mut state.grid, &buf[..n]);
            state.changed();
            #[cfg(feature = "validation")]
            shared.changed.notify_all();
            Ok(ReadResult::Data)
        }
        Err(e) if transient(&e) => Ok(ReadResult::Empty),
        // Linux signals the slave's close as EIO.
        Err(e) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
            Ok(ReadResult::End)
        }
        Err(e) => Err(e.into()),
    }
}
