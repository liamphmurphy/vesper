//! Port of `server/internal/browserext`.
//!
//! Built-in browser tab sharing policy, extension tokens, share lifecycle,
//! and Co-Pilot Browser Mode action gating and command execution.

pub mod copilot;
pub mod policy;
pub mod shares;
pub mod tokens;

pub use copilot::{
    CMD_APPROVED, CMD_AWAITING_APPROVAL, CMD_CANCELED, CMD_COMPLETED, CMD_DENIED, CMD_FAILED,
    CMD_PENDING, CMD_RUNNING, CoPilotCommand, CoPilotCommandResultInput, CoPilotElement,
    CoPilotRect, CoPilotState, CoPilotStoredResult, GATE_CAPTCHA, GATE_DESTRUCTIVE_ACTION,
    GATE_EXTERNAL_NAVIGATION, GATE_FILE_UPLOAD, GATE_FORM_SUBMIT, PAUSE_CAPTCHA, PAUSE_TAKE_OVER,
    SetCoPilotParams, classify_action_gate, element_display_label, is_sensitive_input,
};
pub use policy::{
    BUILTIN_NEVER_SHARE, BrowserExtError, MAX_PROMPT_RUNES, MAX_SCREENSHOT_BYTES,
    MAX_SELECTION_RUNES, MAX_TEXT_RUNES, MAX_TITLE_RUNES, MAX_URL_BYTES, ask_message, check_url,
    clip, clip_body, never_share, normalize_host, same_page, untrusted,
};
pub use shares::{
    STOP_BY_PERSON, STOP_LEFT_PAGE, STOP_NEVER_SHARE, STOP_REPLACED, STOP_TAB_CLOSED, Service,
    ServiceError, Snapshot, StartInput, err_stopped,
};
pub use tokens::{TOKEN_PREFIX, TokenError, mint_token, token_user};
