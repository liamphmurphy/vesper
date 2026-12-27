//! Layer 0 wire protocol for the Three-Plane Architecture compute runner
//! channel (`vesper serve` Control Plane <-> `vesper runner` Compute Node over
//! outbound WebSocket `WS /api/v1/runner-nodes/ws`).
//!
//! Kept separate from `vesper-proto` (which `vesper-client` links into the
//! Apple XCFramework) so runner-node protocol changes never invalidate
//! `VesperClientFFI` or trigger Swift/iOS rebuilds.

pub mod gate_caps;
pub mod harness_caps;
pub mod helm;
pub mod k8s;
pub mod runner_node;

pub use k8s::*;
pub use runner_node::*;

/// An authenticated dev workload with real guest PTY and resize controls.
pub const TURN_PTY_V1: &str = "terminal:turn-pty-v1";
