//! A fresh bounded channel pair for every WebSocket. No socket credentials
//! or reconnect buffers belong in a tab, or in the closed-tab history.
use super::*;
use rio_vt::performer::handler::Processor;
use std::sync::atomic::{AtomicBool, Ordering};

pub enum Frame {
    Input(Vec<u8>),
    Resize(u16, u16),
}

pub struct RemoteIo {
    pub frames: Receiver<Frame>,
    pub cancelled: Sender<()>,
    state: Arc<Shared>,
    ready: Arc<AtomicBool>,
    parser: Processor,
    _finished: Sender<()>,
}

impl RemoteIo {
    pub fn connected(&self) {
        self.ready.store(true, Ordering::Release);
        self.state.state.lock().unwrap().changed();
    }
    pub fn receive(&mut self, bytes: &[u8]) {
        let mut state = self.state.state.lock().unwrap();
        self.parser.advance(&mut state.grid, bytes);
        state.changed();
    }
    pub fn fail(&self, why: &str) {
        self.ready.store(false, Ordering::Release);
        self.frames.close();
        let mut state = self.state.state.lock().unwrap();
        if state.status == Status::Running {
            state.status = Status::Failed(why.to_owned());
            state.changed();
        }
    }
}
impl Drop for RemoteIo {
    fn drop(&mut self) {
        self.fail("Disconnected. Reconnect to open a fresh shell.");
    }
}

impl Session {
    pub fn remote(size: PtySize) -> Result<(Self, RemoteIo)> {
        validate(size)?;
        let (tx, frames) = async_channel::bounded(64);
        tx.try_send(Frame::Resize(size.cols, size.rows))
            .expect("initial resize fits");
        let (cancelled, stop) = async_channel::bounded(1);
        let (complete, finished) = async_channel::bounded(1);
        let size = Arc::new(Mutex::new(size));
        let ready = Arc::new(AtomicBool::new(false));
        let queue = Queue::Remote(tx, ready.clone());
        let replies = grid::Replies(queue.clone(), size.clone());
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                grid: grid::grid(*size.lock().unwrap(), replies),
                status: Status::Running,
                master: None,
                redraw: None,
                activity: None,
            }),
            #[cfg(feature = "validation")]
            changed: Condvar::new(),
        });
        let io = RemoteIo {
            frames,
            cancelled,
            state: shared.clone(),
            ready,
            parser: Processor::default(),
            _finished: complete,
        };
        Ok((
            Self {
                input: Input { queue, wake: None },
                size,
                shared,
                pid: 0,
                finished,
                stop: Some(stop),
            },
            io,
        ))
    }
    pub fn connecting(&self) -> bool {
        matches!(&self.input.queue,Queue::Remote(_,ready) if !ready.load(Ordering::Acquire))
            && self.status() == Status::Running
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn connection_scopes_input_resize_replies_and_disconnect() {
        let (s, mut io) = Session::remote(dimensions(80, 24)).unwrap();
        assert!(matches!(io.frames.try_recv(), Ok(Frame::Resize(80, 24))));
        assert!(s.send(b"before auth").is_err());
        s.resize(dimensions(90, 32)).unwrap();
        io.connected();
        assert!(matches!(io.frames.try_recv(), Ok(Frame::Resize(90, 32))));
        s.send(b"hello").unwrap();
        assert!(matches!(io.frames.try_recv(),Ok(Frame::Input(v)) if v==b"hello"));
        io.receive(b"hello\x1b[6n");
        assert!(s.inspect(text).contains("hello"));
        assert!(matches!(io.frames.try_recv(),Ok(Frame::Input(v)) if v.ends_with(b"R")));
        let stale = s.sender();
        drop(io);
        assert!(stale.try_send(vec![1]).is_err());
        assert!(matches!(s.status(), Status::Failed(_)));
        let (fresh, new_io) = Session::remote(dimensions(80, 24)).unwrap();
        new_io.connected();
        assert!(matches!(
            new_io.frames.try_recv(),
            Ok(Frame::Resize(80, 24))
        ));
        assert!(new_io.frames.is_empty());
        drop(fresh);
        assert!(new_io.cancelled.is_closed());
    }
}
