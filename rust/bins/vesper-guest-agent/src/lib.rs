//! `vesper-guest-agent`: PID 1 inside Linux microVMs. It serves the host's
//! RPC (`vesper_guest_proto`) over AF_VSOCK: process execution with cgroup
//! limits, guest file I/O, networking (transparent egress proxy, DNS stub,
//! playground bridge), the Nix daemon, and dockerd behind a per-turn guard.
//!
//! Supports Linux microVMs (PID 1 init, cgroups, egress, Nix, Docker) and
//! macOS guest VMs (LaunchDaemon over AF_VSOCK, process-group cleanup). On
//! other platforms the init/network/docker hooks fail or no-op as
//! `init_other.go` does, so the agent still runs on a host with
//! `--listen-unix` for tests.

pub mod agent; // agent.go: RPC dispatch, file ops, exec
pub mod display; // headless Wayland (labwc) supervisor & PORT_DISPLAY streaming
pub mod docker; // docker_guard.go, docker_linux.go, docker_bind_*.go
pub mod exec_tracker; // agent.go's execTracker, shared with docker
pub mod fileops; // fileops_unix.go
pub mod init; // init_linux.go / init_other.go
pub mod net; // net_linux.go
pub mod nix; // nix_linux.go
pub mod pty; // pty_linux.go
pub mod vsock; // vsock_linux.go, vsock_unix.go

/// Reported to the host in the ready handshake and logs.
pub const AGENT_VERSION: &str = "vesper-guest-agent/0.1";
