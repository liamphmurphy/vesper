//! `vesper-guest-agent`: PID 1 inside Linux microVMs. It serves the host's
//! RPC (`vesper_guest_proto`) over AF_VSOCK: process execution with cgroup
//! limits, guest file I/O, networking (transparent egress proxy, DNS stub,
//! playground bridge), the Nix daemon, and dockerd behind a per-turn guard.
//!
//! Supports Linux microVMs (PID 1 init, cgroups, egress, Nix, Docker). On
//! non-Linux hosts the init/network/docker hooks fail or no-op so the agent
//! still compiles and runs with `--listen-unix` for host tests.

pub mod agent; // RPC dispatch, file ops, exec
pub mod display; // headless Wayland (labwc) supervisor & PORT_DISPLAY streaming
pub mod docker; // dockerd and the per-turn Docker guard
pub mod exec_tracker; // exec tracking, shared with docker
pub mod fileops; // confined guest file operations
pub mod init; // PID 1 duties
pub mod net; // guest networking
pub mod nix; // Nix daemon
pub mod pty; // pseudo-terminals
pub mod vsock; // AF_VSOCK listeners and dialing

/// Reported to the host in the ready handshake and logs.
pub const AGENT_VERSION: &str = "vesper-guest-agent/0.1";
