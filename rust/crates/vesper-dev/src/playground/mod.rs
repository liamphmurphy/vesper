//! Port of `server/internal/playground`.
//!
//! Playground specs, validation, longest-prefix routing, Preview iframe probe
//! injection, and the reverse-proxy/OpenAPI/logs gateway.

pub mod gateway;
pub mod probe;
pub mod spec;

pub use gateway::{
    AGENT_COOKIE, AGENT_HEADER, Backend, CustomHandler, Gateway, GatewayError, GatewayRequest,
    GatewayResponse, Live, LogLine, MAX_SPEC_BYTES, OpenAPIRef, SessionValidator,
    WELL_KNOWN_SPEC_PATHS, looks_like_spec, spec_json, strip_cookies, without_frame_ancestors,
};
pub use probe::{MAX_PROBED_PAGE, PROBE_TAG, inject_probe_bytes, render_probe_script};
pub use spec::{
    InvalidError, MAX_PROCESSES, MAX_ROUTES, MAX_SETUP, Process, RESERVED_PREFIX, Route, Spec,
};
