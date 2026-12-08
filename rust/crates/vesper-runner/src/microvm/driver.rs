//! MicroVM driver contract and in-memory test driver.
//!
//! Ported from `server/internal/runner/microvm/driver.go` and `driver_mem.go`.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use vesper_guest_proto::{Client, Dial, PORT_RPC};

/// Boxed `Send` future used by dyn-compatible async traits in this module.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Bidirectional async byte stream exchanged over AF_VSOCK or in-memory pipes.
///
/// Blanket-implemented for every `AsyncRead + AsyncWrite + Unpin + Send + 'static`
/// type so `tokio::io::DuplexStream`, `tokio::net::UnixStream`, and
/// `tokio::net::TcpStream` all work interchangeably with
/// [`vesper_guest_proto::Client`].
pub trait ByteStream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> ByteStream for T {}

/// Handles an incoming guest-to-host connection on a listened vsock port.
/// Ownership of `conn` passes to the handler.
pub type VSockHandler = Arc<dyn Fn(Box<dyn ByteStream>) + Send + Sync>;

type DialFn = Arc<dyn Fn() -> BoxFuture<'static, io::Result<Box<dyn ByteStream>>> + Send + Sync>;

/// Concrete [`vesper_guest_proto::Dial`] implementation returned by [`Vm::client`].
#[derive(Clone)]
pub struct VmDialer {
    dial: DialFn,
}

impl VmDialer {
    pub fn new<F, Fut>(f: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = io::Result<Box<dyn ByteStream>>> + Send + 'static,
    {
        Self {
            dial: Arc::new(move || Box::pin(f())),
        }
    }
}

impl Dial for VmDialer {
    type Conn = Box<dyn ByteStream>;

    fn dial(&self) -> impl Future<Output = io::Result<Self::Conn>> + Send {
        (self.dial)()
    }
}

/// Guest-agent RPC client backed by a [`Vm`]'s AF_VSOCK dialer.
pub type GuestClient = Client<VmDialer>;

/// Describes a virtio-blk image attached to a microVM.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveSpec {
    pub path: PathBuf,
    pub read_only: bool,
}

/// Describes a host directory exposed to the guest over virtiofs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtioFsSpec {
    pub tag: String,
    pub host_dir: PathBuf,
    pub read_only: bool,
}

/// Boots a macOS guest from an installed disk instead of a Linux kernel.
/// Its first drive is the macOS disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MacOsBoot {
    /// `VZMacHardwareModel`'s data representation, from the golden image the
    /// disk was installed with.
    pub hardware_model: Vec<u8>,
    /// The VM's own copy of the golden image's auxiliary storage (NVRAM).
    /// The VM writes to it.
    pub aux_storage_path: PathBuf,
    /// Holds `VZMacMachineIdentifier`'s data representation; the driver creates
    /// a new identifier there when the file doesn't exist. Two VMs running at
    /// once must not share one.
    pub machine_id_path: PathBuf,
}

/// Virtual hardware and boot configuration for a microVM.
///
/// MicroVMs deliberately attach zero virtio-net devices; all external
/// communication passes over `AF_VSOCK`.
#[derive(Clone, Default)]
pub struct VmConfig {
    pub kernel_path: PathBuf,
    pub command_line: String,
    /// When set, boots a macOS guest; `kernel_path` and `command_line` are
    /// then unused.
    pub macos: Option<MacOsBoot>,
    pub cpus: u32,
    pub memory_bytes: u64,
    pub drives: Vec<DriveSpec>,
    pub shares: Vec<VirtioFsSpec>,
    pub listeners: HashMap<u32, VSockHandler>,
    /// Bounds the wait for the guest agent; zero uses the driver's default.
    pub boot_timeout: Duration,
}

impl fmt::Debug for VmConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut ports: Vec<u32> = self.listeners.keys().copied().collect();
        ports.sort_unstable();
        f.debug_struct("VmConfig")
            .field("kernel_path", &self.kernel_path)
            .field("command_line", &self.command_line)
            .field("macos", &self.macos)
            .field("cpus", &self.cpus)
            .field("memory_bytes", &self.memory_bytes)
            .field("drives", &self.drives)
            .field("shares", &self.shares)
            .field("listener_ports", &ports)
            .field("boot_timeout", &self.boot_timeout)
            .finish()
    }
}

/// A running microVM instance.
pub trait Vm: Send + Sync {
    /// Returns a guest-agent RPC client dialing [`PORT_RPC`] on this VM.
    fn client(&self) -> GuestClient;

    /// Opens a host-to-guest `AF_VSOCK` stream on `port`.
    fn dial_vsock(&self, port: u32) -> BoxFuture<'_, io::Result<Box<dyn ByteStream>>>;

    /// Sets the virtio-balloon target memory size in bytes.
    fn set_memory_target(&self, bytes: u64) -> BoxFuture<'_, io::Result<()>>;

    /// Returns captured serial console output (best-effort diagnostics).
    fn console_output(&self) -> BoxFuture<'_, String>;

    /// Stops the microVM and releases its resources.
    fn stop(&self) -> BoxFuture<'_, io::Result<()>>;

    /// Whether [`pause`](Self::pause) and [`resume`](Self::resume) work (Go's
    /// optional `Pauser` interface).
    fn can_pause(&self) -> bool {
        false
    }

    /// Pauses guest vCPUs while idle without losing booted state.
    fn pause(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "microvm: pause not supported by driver",
            ))
        })
    }

    /// Resumes paused guest vCPUs.
    fn resume(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "microvm: resume not supported by driver",
            ))
        })
    }
}

/// Starts isolated microVM instances.
pub trait Driver: Send + Sync {
    fn start(&self, cfg: VmConfig) -> BoxFuture<'_, io::Result<Arc<dyn Vm>>>;

    /// Whether this is the in-memory test driver (Go type-asserts `*MemDriver`).
    fn is_memory(&self) -> bool {
        false
    }
}

/// In-memory [`Driver`] for unit tests that do not boot a real VM.
#[derive(Default)]
pub struct MemDriver {
    started: Mutex<Vec<VmConfig>>,
    vms: Mutex<Vec<Arc<MemVm>>>,
    handler: Option<VSockHandler>,
    extra_listeners: Mutex<HashMap<u32, VSockHandler>>,
}

impl MemDriver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_handler(handler: VSockHandler) -> Self {
        Self {
            started: Mutex::new(Vec::new()),
            vms: Mutex::new(Vec::new()),
            handler: Some(handler),
            extra_listeners: Mutex::new(HashMap::new()),
        }
    }

    /// Starts a [`MemVm`] and returns its concrete handle for test assertions.
    pub fn start_mem(&self, mut cfg: VmConfig) -> Arc<MemVm> {
        for (port, h) in self
            .extra_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            cfg.listeners.entry(*port).or_insert_with(|| h.clone());
        }
        {
            let mut started = self.started.lock().unwrap_or_else(|e| e.into_inner());
            started.push(cfg.clone());
        }
        let target = cfg.memory_bytes;
        let vm = Arc::new(MemVm {
            inner: Arc::new(MemVmInner {
                state: Mutex::new(MemVmState {
                    target,
                    paused: false,
                    pause_count: 0,
                    resume_count: 0,
                    stopped: false,
                }),
                cfg,
                handler: self.handler.clone(),
            }),
        });
        self.vms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&vm));
        vm
    }

    /// Serves `port` in every VM started after this call (the guest side of a
    /// service a test stands in for, such as dockerd).
    pub fn listen(&self, port: u32, handler: VSockHandler) {
        self.extra_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(port, handler);
    }

    /// The VMs started so far, in order.
    pub fn vms(&self) -> Vec<Arc<MemVm>> {
        self.vms.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Copy of the configs VMs were started with, safe to call concurrently.
    pub fn configs(&self) -> Vec<VmConfig> {
        let started = self.started.lock().unwrap_or_else(|e| e.into_inner());
        started.clone()
    }
}

impl Driver for MemDriver {
    fn is_memory(&self) -> bool {
        true
    }

    fn start(&self, cfg: VmConfig) -> BoxFuture<'_, io::Result<Arc<dyn Vm>>> {
        let vm = self.start_mem(cfg);
        Box::pin(async move { Ok(vm as Arc<dyn Vm>) })
    }
}

struct MemVmState {
    target: u64,
    paused: bool,
    pause_count: usize,
    resume_count: usize,
    stopped: bool,
}

struct MemVmInner {
    state: Mutex<MemVmState>,
    cfg: VmConfig,
    handler: Option<VSockHandler>,
}

impl MemVmInner {
    fn dial_vsock_sync(&self, port: u32) -> io::Result<Box<dyn ByteStream>> {
        let (stopped, paused) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.stopped, st.paused)
        };
        if stopped {
            return Err(io::Error::other("microvm: vm stopped"));
        }
        if paused {
            return Err(io::Error::other("microvm: vm paused"));
        }
        if let (true, Some(h)) = (port == PORT_RPC, &self.handler) {
            let (a, b) = tokio::io::duplex(64 << 10);
            h(Box::new(b));
            return Ok(Box::new(a));
        }
        if let Some(ln) = self.cfg.listeners.get(&port) {
            let (a, b) = tokio::io::duplex(64 << 10);
            ln(Box::new(b));
            return Ok(Box::new(a));
        }
        Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "microvm: vsock port not listening in MemVm",
        ))
    }
}

/// In-memory [`Vm`] for fast host tests.
pub struct MemVm {
    inner: Arc<MemVmInner>,
}

impl MemVm {
    pub fn memory_target(&self) -> u64 {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .target
    }

    pub fn paused(&self) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .paused
    }

    pub fn pause_count(&self) -> usize {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pause_count
    }

    pub fn resume_count(&self) -> usize {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resume_count
    }

    pub fn stopped(&self) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stopped
    }
}

impl Vm for MemVm {
    fn can_pause(&self) -> bool {
        true
    }

    fn client(&self) -> GuestClient {
        let inner = Arc::clone(&self.inner);
        Client::new(VmDialer::new(move || {
            let inner = Arc::clone(&inner);
            async move { inner.dial_vsock_sync(PORT_RPC) }
        }))
    }

    fn dial_vsock(&self, port: u32) -> BoxFuture<'_, io::Result<Box<dyn ByteStream>>> {
        let res = self.inner.dial_vsock_sync(port);
        Box::pin(async move { res })
    }

    fn set_memory_target(&self, bytes: u64) -> BoxFuture<'_, io::Result<()>> {
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.target = bytes;
        }
        Box::pin(async { Ok(()) })
    }

    fn console_output(&self) -> BoxFuture<'_, String> {
        Box::pin(async { String::new() })
    }

    fn stop(&self) -> BoxFuture<'_, io::Result<()>> {
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.paused = false;
            st.stopped = true;
        }
        Box::pin(async { Ok(()) })
    }

    fn pause(&self) -> BoxFuture<'_, io::Result<()>> {
        let res = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stopped {
                Err(io::Error::other("microvm: vm stopped"))
            } else {
                if !st.paused {
                    st.paused = true;
                    st.pause_count += 1;
                }
                Ok(())
            }
        };
        Box::pin(async move { res })
    }

    fn resume(&self) -> BoxFuture<'_, io::Result<()>> {
        let res = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stopped {
                Err(io::Error::other("microvm: vm stopped"))
            } else if !st.paused {
                Ok(())
            } else {
                st.paused = false;
                st.resume_count += 1;
                Ok(())
            }
        };
        Box::pin(async move { res })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use vesper_guest_proto::{PingResp, read_frame, write_response};

    #[tokio::test]
    async fn mem_driver_lifecycle() {
        let d = MemDriver::new();
        let vm = d.start_mem(VmConfig {
            kernel_path: PathBuf::from("/tmp/k"),
            memory_bytes: 1024 << 20,
            drives: vec![DriveSpec {
                path: PathBuf::from("/tmp/root.erofs"),
                read_only: true,
            }],
            ..Default::default()
        });
        assert_eq!(d.configs().len(), 1);
        assert_eq!(d.configs()[0].kernel_path, PathBuf::from("/tmp/k"));

        vm.set_memory_target(512 << 20).await.unwrap();
        assert_eq!(vm.memory_target(), 512 << 20);

        vm.stop().await.unwrap();
        assert!(vm.stopped());
    }

    #[tokio::test]
    async fn mem_vm_pause_resume_and_vsock_routing() {
        let mut listeners: HashMap<u32, VSockHandler> = HashMap::new();
        listeners.insert(
            7000,
            Arc::new(|mut conn| {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4];
                    conn.read_exact(&mut buf).await.unwrap();
                    conn.write_all(&buf).await.unwrap();
                });
            }),
        );

        let rpc_handler: VSockHandler = Arc::new(|conn| {
            tokio::spawn(async move {
                let (mut rd, mut wr) = tokio::io::split(conn);
                let _req = read_frame(&mut rd).await.unwrap();
                let pong = PingResp {
                    version: "test-1".into(),
                    boot_time_ns: 42,
                };
                let _ = write_response(&mut wr, 1, Some(&pong)).await;
            });
        });

        let drv = MemDriver::with_handler(rpc_handler);
        let vm = drv.start_mem(VmConfig {
            memory_bytes: 256 << 20,
            listeners,
            ..Default::default()
        });

        // Dial custom listener port.
        let mut stream = vm.dial_vsock(7000).await.unwrap();
        stream.write_all(b"ping").await.unwrap();
        let mut out = [0u8; 4];
        stream.read_exact(&mut out).await.unwrap();
        assert_eq!(&out, b"ping");

        // Dial PORT_RPC via GuestClient.
        let pong = vm.client().ping().await.unwrap();
        assert_eq!(pong.version, "test-1");
        assert_eq!(pong.boot_time_ns, 42);

        // Unregistered port fails.
        assert!(vm.dial_vsock(9999).await.is_err());

        // Pause / resume idempotency and dial rejection while paused.
        vm.pause().await.unwrap();
        vm.pause().await.unwrap();
        assert!(vm.paused());
        assert_eq!(vm.pause_count(), 1);
        assert!(vm.dial_vsock(7000).await.is_err());

        vm.resume().await.unwrap();
        vm.resume().await.unwrap();
        assert!(!vm.paused());
        assert_eq!(vm.resume_count(), 1);

        // Stop rejects subsequent dial, pause, and resume.
        vm.stop().await.unwrap();
        assert!(vm.stopped());
        assert!(vm.dial_vsock(7000).await.is_err());
        assert!(vm.pause().await.is_err());
        assert!(vm.resume().await.is_err());
    }
}
