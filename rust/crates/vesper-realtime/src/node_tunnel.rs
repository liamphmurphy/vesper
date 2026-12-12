//! Plane 1 <-> Plane 2 `NodeTunnelRouter`: multiplexes reverse TCP/HTTP/WS
//! tunnels (`TunnelOpen`, `TunnelOpenAck`, binary `TunnelDataHeader`, `TunnelClose`)
//! over active compute-node WebSocket links with zero inbound runner ports.

#[derive(Debug, Default)]
pub struct NodeTunnelRouter;

impl NodeTunnelRouter {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}
