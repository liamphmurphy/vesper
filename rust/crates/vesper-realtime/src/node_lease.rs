//! Plane 1 `NodeLeaseCoordinator`: manages outbound runner node WebSocket links,
//! turn assignment leases, monotonic `TurnEvents` deduplication, steering/cancel,
//! and turn settlement.

#[derive(Debug, Default)]
pub struct NodeLeaseCoordinator;

impl NodeLeaseCoordinator {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}
