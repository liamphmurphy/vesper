//! Messaging bridge: inbound chat-platform messages, security checks, triage and sync.

pub mod bridge;
pub mod security;
pub mod service;
pub mod sync_loop;
pub mod triage;

pub use bridge::{
    AlertPayload, ExecCommandFn, ExternalMessageId, IMessageAdapter, InboundMessage,
    PollMessagesFn, PolledMessage, SignalAdapter, Transport, TransportHealth, format_alert_text,
};
pub use security::{Coalescer, in_quiet_hours, is_allowlisted, normalize_sender, scrub_secrets};
pub use service::{ChatRouteFn, Config, InboundResult, Service, TriageActionFn, TriageItem};
pub use triage::{CommandKind, ParsedCommand, generate_triage_code, parse_inbound};
