//! Dev workspace terminal & Step Into Run rules (`DevTerminalLogic.swift`).

use serde::{Deserialize, Serialize};

use super::util::{base64_decode, format_iso8601_millis, format_utc_compact};

pub const OSC52_MAX_PAYLOAD: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlTermShortcutItem {
    pub keys: String,
    pub description: String,
}

pub type ShortcutItem = EnTlTermShortcutItem;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlTermShortcutGroup {
    pub title: String,
    pub items: Vec<EnTlTermShortcutItem>,
}

pub type ShortcutGroup = EnTlTermShortcutGroup;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlTermEditedFileStat {
    #[serde(default)]
    pub additions: i64,
    #[serde(default)]
    pub deletions: i64,
}

pub type EditedFileStat = EnTlTermEditedFileStat;

fn bracket_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

pub fn socket_url(
    scheme: Option<&str>,
    host: Option<&str>,
    port: i64,
    cols: i64,
    rows: i64,
) -> Option<String> {
    let host = host.filter(|h| !h.is_empty())?;
    if !(1..=65535).contains(&port) {
        return None;
    }
    let bracketed = bracket_host(host);
    let ws_scheme = if scheme.is_some_and(|s| s.eq_ignore_ascii_case("https")) {
        "wss"
    } else {
        "ws"
    };
    Some(format!(
        "{ws_scheme}://{bracketed}:{port}/ws?cols={}&rows={}",
        cols.max(1),
        rows.max(1)
    ))
}

pub fn origin(scheme: Option<&str>, host: Option<&str>, port: Option<i64>) -> Option<String> {
    let scheme = scheme.filter(|s| !s.is_empty())?.to_ascii_lowercase();
    let host = host.filter(|h| !h.is_empty())?;
    let bracketed = bracket_host(host);
    match port {
        Some(p) => Some(format!("{scheme}://{bracketed}:{p}")),
        None => Some(format!("{scheme}://{bracketed}")),
    }
}

pub fn resize_message(cols: i64, rows: i64) -> String {
    format!(
        "{{\"type\":\"resize\",\"cols\":{},\"rows\":{}}}",
        cols.max(1),
        rows.max(1)
    )
}

pub fn status_tone(state: &str) -> &'static str {
    match state {
        "ready" => "done",
        "starting" => "human",
        "error" => "blocked",
        _ => "neutral",
    }
}

pub fn status_label(enabled: bool, state: &str, step: Option<&str>) -> String {
    let clean_step = step.filter(|s| !s.is_empty());
    if !enabled && state == "stopped" {
        return "Stopped (not configured)".to_string();
    }
    if state == "starting" {
        return match clean_step {
            Some(s) => format!("Starting · {s}"),
            None => "Starting…".to_string(),
        };
    }
    if state == "ready" {
        return "Ready".to_string();
    }
    if state == "error" {
        return "Error".to_string();
    }
    "Stopped".to_string()
}

pub fn pill(connection: &str, enabled: bool, state: &str, step: Option<&str>) -> (String, String) {
    match connection {
        "connected" => ("Connected · tmux".to_string(), "done".to_string()),
        "connecting" => ("Connecting…".to_string(), status_tone(state).to_string()),
        _ => (
            status_label(enabled, state, step),
            status_tone(state).to_string(),
        ),
    }
}

pub fn is_busy(state: &str, action: Option<&str>) -> bool {
    state == "starting" || action.is_some_and(|a| !a.is_empty())
}

pub fn is_fullscreen_shortcut(
    key: &str,
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
) -> bool {
    if !(command || control) || !shift || option {
        return false;
    }
    key == "\r" || key == "\u{3}"
}

pub fn tmux_prefix_label(prefix: Option<&str>) -> &'static str {
    match prefix {
        Some("C-a") => "Ctrl+a",
        Some("C-Space") => "Ctrl+Space",
        Some("C-s") => "Ctrl+s",
        _ => "Ctrl+b",
    }
}

pub fn shortcut_groups(tmux_prefix: Option<&str>) -> Vec<ShortcutGroup> {
    let p = tmux_prefix_label(tmux_prefix);
    let item = |k: String, d: &str| ShortcutItem {
        keys: k,
        description: d.to_string(),
    };
    vec![
        ShortcutGroup {
            title: "LazyVim & Neovim".to_string(),
            items: vec![
                item("Space".to_string(), "Leader menu (which-key)"),
                item("Space f f".to_string(), "Find files across /workspace"),
                item("Space /".to_string(), "Live grep (ripgrep)"),
                item("Space e".to_string(), "Toggle file explorer"),
                item("Space g g".to_string(), "Open lazygit"),
                item("Space f t".to_string(), "Toggle floating terminal"),
                item(
                    "Ctrl+h / j / k / l".to_string(),
                    "Move between editor splits",
                ),
                item("Ctrl+w".to_string(), "Window management prefix"),
            ],
        },
        ShortcutGroup {
            title: format!("tmux ({p} prefix)"),
            items: vec![
                item(format!("{p} c"), "New shell window"),
                item(format!("{p} n / p"), "Next / previous window"),
                item(
                    format!("{p} % / \""),
                    "Split pane vertically / horizontally",
                ),
                item(format!("{p} o"), "Cycle panes"),
                item(format!("{p} ["), "Scroll / copy mode (q to exit)"),
                item(format!("{p} d"), "Detach session (keeps running)"),
            ],
        },
        ShortcutGroup {
            title: "Mac app & Full screen".to_string(),
            items: vec![
                item("Cmd/Ctrl+Shift+Enter".to_string(), "Toggle full screen"),
                item("Ctrl+Cmd+S".to_string(), "Toggle left sidebar"),
                item(
                    "Esc, Ctrl+W / T / N".to_string(),
                    "Always sent to the terminal",
                ),
                item("Option+key".to_string(), "Sent as Meta (Alt)"),
                item(
                    "Cmd+C / Cmd+V".to_string(),
                    "Copy selection / paste into terminal",
                ),
                item(
                    "Shift+drag".to_string(),
                    "Select text bypassing tmux mouse mode",
                ),
                item(
                    "Vesper ▸ Secure Keyboard Entry".to_string(),
                    "Keep other apps from reading keystrokes",
                ),
            ],
        },
    ]
}

pub fn osc52_text_from_base64(base64_data: &str) -> Option<String> {
    let bytes = base64_decode(base64_data)?;
    if bytes.is_empty() || bytes.len() > OSC52_MAX_PAYLOAD / 4 * 3 {
        return None;
    }
    String::from_utf8(bytes).ok()
}

pub fn snapshot_lines(text: &str, max_lines: i64) -> Vec<String> {
    let rows: Vec<String> = text
        .split('\n')
        .map(|line| line.trim_end_matches([' ', '\t']).to_string())
        .collect();
    let Some(end) = rows.iter().rposition(|r| !r.is_empty()) else {
        return Vec::new();
    };
    let cap = max_lines.max(1) as usize;
    let start = (end + 1).saturating_sub(cap);
    rows.get(start..=end)
        .map(<[String]>::to_vec)
        .unwrap_or_default()
}

pub fn snapshot_filename(epoch_secs: i64) -> String {
    format!("dev-terminal-{}.md", format_utc_compact(epoch_secs))
}

pub fn fence(s: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for ch in s.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let ticks = "`".repeat((longest + 1).max(3));
    format!("{ticks}\n{s}\n{ticks}")
}

pub fn snapshot_markdown(
    lines: &[String],
    selection: Option<&str>,
    cols: i64,
    rows: i64,
    epoch_ms: i64,
) -> String {
    let captured = format_iso8601_millis(epoch_ms);
    let mut out: Vec<String> = vec![
        "# Dev terminal snapshot".to_string(),
        String::new(),
        format!("- Captured: {captured}"),
        format!("- Size: {cols}x{rows}"),
        String::new(),
    ];
    if let Some(sel) = selection.map(str::trim).filter(|s| !s.is_empty()) {
        out.push("## Selected text".to_string());
        out.push(String::new());
        out.push(fence(sel));
        out.push(String::new());
    }
    let noun = if lines.len() == 1 { "line" } else { "lines" };
    out.push(format!(
        "## Visible terminal output ({} {noun})",
        lines.len()
    ));
    out.push(String::new());
    if lines.is_empty() {
        out.push("(empty)".to_string());
    } else {
        out.push(fence(&lines.join("\n")));
    }
    let text = out.join("\n");
    let trimmed = text.trim_end_matches(char::is_whitespace);
    format!("{trimmed}\n")
}

pub fn wants_secure_input(enabled: bool, terminal_focused: bool, window_is_key: bool) -> bool {
    enabled && terminal_focused && window_is_key
}

pub fn chat_session_tone(state: &str) -> &'static str {
    match state {
        "attached" => "done",
        "attaching" | "handing_back" | "handingBack" => "human",
        "error" => "blocked",
        _ => "neutral",
    }
}

pub fn chat_session_label(state: &str, available: bool, step: Option<&str>) -> String {
    let clean_step = step.filter(|s| !s.is_empty());
    match state {
        "attaching" => match clean_step {
            Some(s) => format!("Attaching · {s}"),
            None => "Attaching microVM…".to_string(),
        },
        "attached" => "Attached · microVM".to_string(),
        "handing_back" | "handingBack" => match clean_step {
            Some(s) => format!("Handing back · {s}"),
            None => "Handing back…".to_string(),
        },
        "error" => "Attach error".to_string(),
        _ => {
            if available {
                "Ready to attach".to_string()
            } else {
                "No active repository".to_string()
            }
        }
    }
}

pub fn chat_session_pill(
    connection: &str,
    state: &str,
    available: bool,
    step: Option<&str>,
) -> (String, String) {
    match connection {
        "connected" => ("microVM · vsock PTY".to_string(), "done".to_string()),
        "connecting" => (
            "Connecting PTY…".to_string(),
            chat_session_tone(state).to_string(),
        ),
        _ => (
            chat_session_label(state, available, step),
            chat_session_tone(state).to_string(),
        ),
    }
}

pub fn is_chat_session_busy(state: &str, has_action: bool) -> bool {
    matches!(state, "attaching" | "handing_back" | "handingBack") || has_action
}

pub fn is_chat_session_active(state: &str) -> bool {
    matches!(
        state,
        "attaching" | "attached" | "handing_back" | "handingBack"
    )
}

pub fn short_sha(sha: &str) -> String {
    let trimmed = sha.trim();
    trimmed.chars().take(7).collect()
}

pub fn edited_totals(files: &[EditedFileStat]) -> (i64, i64, i64) {
    let mut adds = 0i64;
    let mut dels = 0i64;
    for f in files {
        adds += f.additions.max(0);
        dels += f.deletions.max(0);
    }
    (files.len() as i64, adds, dels)
}

pub fn edited_summary(files: &[EditedFileStat]) -> String {
    if files.is_empty() {
        return "Clean working tree".to_string();
    }
    let (count, adds, dels) = edited_totals(files);
    let noun = if count == 1 { "file" } else { "files" };
    format!("{count} {noun} · +{adds} −{dels}")
}

pub fn nav_action(navigator_id: &str, item_id: &str) -> Option<&'static str> {
    if navigator_id != "dev-workspace" {
        return None;
    }
    match item_id {
        "action:send-to-chat" => Some("sendToChat"),
        "action:hand-back" => Some("handBack"),
        "action:revert-edits" => Some("revertEdits"),
        "action:detach" => Some("detach"),
        "action:open-chat" => Some("openChat"),
        "action:reconnect" => Some("reconnect"),
        "action:start" => Some("start"),
        "action:fullscreen" => Some("fullscreen"),
        "action:shortcuts" => Some("shortcuts"),
        "action:settings" => Some("settings"),
        _ => None,
    }
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EnTlTermConnection {
    Connecting,
    Connected,
    Disconnected,
}

impl EnTlTermConnection {
    fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Disconnected => "disconnected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlTermPill {
    pub label: String,
    pub tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlTermEditedTotals {
    pub files: i64,
    pub additions: i64,
    pub deletions: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EnTlTermNavAction {
    SendToChat,
    HandBack,
    RevertEdits,
    Detach,
    OpenChat,
    Reconnect,
    Start,
    Fullscreen,
    Shortcuts,
    Settings,
}

#[uniffi::export]
pub fn en_tl_term_socket_url(
    scheme: Option<String>,
    host: Option<String>,
    port: i64,
    cols: i64,
    rows: i64,
) -> Option<String> {
    socket_url(scheme.as_deref(), host.as_deref(), port, cols, rows)
}

#[uniffi::export]
pub fn en_tl_term_origin(
    scheme: Option<String>,
    host: Option<String>,
    port: Option<i64>,
) -> Option<String> {
    origin(scheme.as_deref(), host.as_deref(), port)
}

#[uniffi::export]
pub fn en_tl_term_resize_message(cols: i64, rows: i64) -> String {
    resize_message(cols, rows)
}

#[uniffi::export]
pub fn en_tl_term_status_tone(state: String) -> String {
    status_tone(&state).to_string()
}

#[uniffi::export]
pub fn en_tl_term_status_label(enabled: bool, state: String, step: Option<String>) -> String {
    status_label(enabled, &state, step.as_deref())
}

#[uniffi::export]
pub fn en_tl_term_pill(
    connection: EnTlTermConnection,
    enabled: bool,
    state: String,
    step: Option<String>,
) -> EnTlTermPill {
    let (label, tone) = pill(connection.as_str(), enabled, &state, step.as_deref());
    EnTlTermPill { label, tone }
}

#[uniffi::export]
pub fn en_tl_term_is_busy(state: String, action: Option<String>) -> bool {
    is_busy(&state, action.as_deref())
}

#[uniffi::export]
pub fn en_tl_term_is_fullscreen_shortcut(
    key: String,
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
) -> bool {
    is_fullscreen_shortcut(&key, command, control, option, shift)
}

#[uniffi::export]
pub fn en_tl_term_tmux_prefix_label(prefix: Option<String>) -> String {
    tmux_prefix_label(prefix.as_deref()).to_string()
}

#[uniffi::export]
pub fn en_tl_term_shortcut_groups(tmux_prefix: Option<String>) -> Vec<EnTlTermShortcutGroup> {
    shortcut_groups(tmux_prefix.as_deref())
}

#[uniffi::export]
pub fn en_tl_term_osc52_text(content: Vec<u8>) -> Option<String> {
    if content.is_empty() || content.len() > OSC52_MAX_PAYLOAD / 4 * 3 {
        return None;
    }
    String::from_utf8(content).ok()
}

#[uniffi::export]
pub fn en_tl_term_snapshot_lines(text: String, max_lines: i64) -> Vec<String> {
    snapshot_lines(&text, max_lines)
}

#[uniffi::export]
pub fn en_tl_term_snapshot_filename(epoch_secs: i64) -> String {
    snapshot_filename(epoch_secs)
}

#[uniffi::export]
pub fn en_tl_term_snapshot_markdown(
    lines: Vec<String>,
    selection: Option<String>,
    cols: i64,
    rows: i64,
    epoch_ms: i64,
) -> String {
    snapshot_markdown(&lines, selection.as_deref(), cols, rows, epoch_ms)
}

#[uniffi::export]
pub fn en_tl_term_fence(text: String) -> String {
    fence(&text)
}

#[uniffi::export]
pub fn en_tl_term_wants_secure_input(
    enabled: bool,
    terminal_focused: bool,
    window_is_key: bool,
) -> bool {
    wants_secure_input(enabled, terminal_focused, window_is_key)
}

#[uniffi::export]
pub fn en_tl_term_chat_session_tone(state: String) -> String {
    chat_session_tone(&state).to_string()
}

#[uniffi::export]
pub fn en_tl_term_chat_session_label(
    state: String,
    available: bool,
    step: Option<String>,
) -> String {
    chat_session_label(&state, available, step.as_deref())
}

#[uniffi::export]
pub fn en_tl_term_chat_session_pill(
    connection: EnTlTermConnection,
    state: String,
    available: bool,
    step: Option<String>,
) -> EnTlTermPill {
    let (label, tone) = chat_session_pill(connection.as_str(), &state, available, step.as_deref());
    EnTlTermPill { label, tone }
}

#[uniffi::export]
pub fn en_tl_term_is_chat_session_busy(state: String, has_action: bool) -> bool {
    is_chat_session_busy(&state, has_action)
}

#[uniffi::export]
pub fn en_tl_term_is_chat_session_active(state: String) -> bool {
    is_chat_session_active(&state)
}

#[uniffi::export]
pub fn en_tl_term_short_sha(sha: String) -> String {
    short_sha(&sha)
}

#[uniffi::export]
pub fn en_tl_term_edited_totals(files: Vec<EnTlTermEditedFileStat>) -> EnTlTermEditedTotals {
    let (count, additions, deletions) = edited_totals(&files);
    EnTlTermEditedTotals {
        files: count,
        additions,
        deletions,
    }
}

#[uniffi::export]
pub fn en_tl_term_edited_summary(files: Vec<EnTlTermEditedFileStat>) -> String {
    edited_summary(&files)
}

#[uniffi::export]
pub fn en_tl_term_nav_action(navigator_id: String, item_id: String) -> Option<EnTlTermNavAction> {
    match nav_action(&navigator_id, &item_id)? {
        "sendToChat" => Some(EnTlTermNavAction::SendToChat),
        "handBack" => Some(EnTlTermNavAction::HandBack),
        "revertEdits" => Some(EnTlTermNavAction::RevertEdits),
        "detach" => Some(EnTlTermNavAction::Detach),
        "openChat" => Some(EnTlTermNavAction::OpenChat),
        "reconnect" => Some(EnTlTermNavAction::Reconnect),
        "start" => Some(EnTlTermNavAction::Start),
        "fullscreen" => Some(EnTlTermNavAction::Fullscreen),
        "shortcuts" => Some(EnTlTermNavAction::Shortcuts),
        "settings" => Some(EnTlTermNavAction::Settings),
        _ => None,
    }
}

// MARK: - Wire DTOs & Dispatch

#[derive(Deserialize)]
struct SocketUrlReq {
    #[serde(default)]
    scheme: Option<String>,
    #[serde(default)]
    host: Option<String>,
    port: i64,
    cols: i64,
    rows: i64,
}

#[derive(Deserialize)]
struct OriginReq {
    #[serde(default)]
    scheme: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<i64>,
}

#[derive(Deserialize)]
struct ResizeReq {
    cols: i64,
    rows: i64,
}

#[derive(Deserialize)]
struct StringReq {
    value: String,
}

#[derive(Deserialize)]
struct OptStringReq {
    #[serde(default)]
    value: Option<String>,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Deserialize)]
struct StatusLabelReq {
    enabled: bool,
    state: String,
    #[serde(default)]
    step: Option<String>,
}

#[derive(Deserialize)]
struct PillReq {
    connection: String,
    enabled: bool,
    state: String,
    #[serde(default)]
    step: Option<String>,
}

#[derive(Serialize)]
struct PillResp {
    label: String,
    tone: String,
}

#[derive(Deserialize)]
struct IsBusyReq {
    state: String,
    #[serde(default)]
    action: Option<String>,
}

#[derive(Deserialize)]
struct FullscreenShortcutReq {
    key: String,
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
}

#[derive(Serialize)]
struct ShortcutGroupsResp {
    groups: Vec<ShortcutGroup>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotLinesReq {
    text: String,
    max_lines: i64,
}

#[derive(Serialize)]
struct LinesResp {
    lines: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotFilenameReq {
    epoch_secs: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotMarkdownReq {
    lines: Vec<String>,
    #[serde(default)]
    selection: Option<String>,
    cols: i64,
    rows: i64,
    epoch_ms: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SecureInputReq {
    enabled: bool,
    terminal_focused: bool,
    window_is_key: bool,
}

#[derive(Deserialize)]
struct ChatSessionLabelReq {
    state: String,
    available: bool,
    #[serde(default)]
    step: Option<String>,
}

#[derive(Deserialize)]
struct ChatSessionPillReq {
    connection: String,
    state: String,
    available: bool,
    #[serde(default)]
    step: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatSessionBusyReq {
    state: String,
    has_action: bool,
}

#[derive(Deserialize)]
struct EditedFilesReq {
    files: Vec<EditedFileStat>,
}

#[derive(Serialize)]
struct EditedTotalsResp {
    files: i64,
    additions: i64,
    deletions: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NavActionReq {
    navigator_id: String,
    item_id: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "terminal.socket_url" => {
            let req: SocketUrlReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: socket_url(
                    req.scheme.as_deref(),
                    req.host.as_deref(),
                    req.port,
                    req.cols,
                    req.rows,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.origin" => {
            let req: OriginReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: origin(req.scheme.as_deref(), req.host.as_deref(), req.port),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.resize_message" => {
            let req: ResizeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: resize_message(req.cols, req.rows),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.status_tone" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: status_tone(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.status_label" => {
            let req: StatusLabelReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: status_label(req.enabled, &req.state, req.step.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.pill" => {
            let req: PillReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (label, tone) = pill(
                &req.connection,
                req.enabled,
                &req.state,
                req.step.as_deref(),
            );
            serde_json::to_string(&PillResp { label, tone }).map_err(|e| e.to_string())
        }
        "terminal.is_busy" => {
            let req: IsBusyReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_busy(&req.state, req.action.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.is_fullscreen_shortcut" => {
            let req: FullscreenShortcutReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_fullscreen_shortcut(
                    &req.key,
                    req.command,
                    req.control,
                    req.option,
                    req.shift,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.tmux_prefix_label" => {
            let req: OptStringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: tmux_prefix_label(req.value.as_deref()).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.shortcut_groups" => {
            let req: OptStringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&ShortcutGroupsResp {
                groups: shortcut_groups(req.value.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.osc52_text" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: osc52_text_from_base64(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.snapshot_lines" => {
            let req: SnapshotLinesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&LinesResp {
                lines: snapshot_lines(&req.text, req.max_lines),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.snapshot_filename" => {
            let req: SnapshotFilenameReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: snapshot_filename(req.epoch_secs),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.snapshot_markdown" => {
            let req: SnapshotMarkdownReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: snapshot_markdown(
                    &req.lines,
                    req.selection.as_deref(),
                    req.cols,
                    req.rows,
                    req.epoch_ms,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.fence" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: fence(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.wants_secure_input" => {
            let req: SecureInputReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: wants_secure_input(req.enabled, req.terminal_focused, req.window_is_key),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.chat_session_tone" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: chat_session_tone(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.chat_session_label" => {
            let req: ChatSessionLabelReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: chat_session_label(&req.state, req.available, req.step.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.chat_session_pill" => {
            let req: ChatSessionPillReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (label, tone) = chat_session_pill(
                &req.connection,
                &req.state,
                req.available,
                req.step.as_deref(),
            );
            serde_json::to_string(&PillResp { label, tone }).map_err(|e| e.to_string())
        }
        "terminal.is_chat_session_busy" => {
            let req: ChatSessionBusyReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_chat_session_busy(&req.state, req.has_action),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.is_chat_session_active" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_chat_session_active(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.short_sha" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: short_sha(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.edited_totals" => {
            let req: EditedFilesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (files, additions, deletions) = edited_totals(&req.files);
            serde_json::to_string(&EditedTotalsResp {
                files,
                additions,
                deletions,
            })
            .map_err(|e| e.to_string())
        }
        "terminal.edited_summary" => {
            let req: EditedFilesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: edited_summary(&req.files),
            })
            .map_err(|e| e.to_string())
        }
        "terminal.nav_action" => {
            let req: NavActionReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: nav_action(&req.navigator_id, &req.item_id).map(str::to_string),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown terminal op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_url_origin_and_resize() {
        assert_eq!(
            socket_url(Some("http"), Some("127.0.0.1"), 8090, 120, 36).as_deref(),
            Some("ws://127.0.0.1:8090/ws?cols=120&rows=36")
        );
        assert_eq!(
            socket_url(Some("https"), Some("vesper.tailnet.ts.net"), 8091, 0, -3).as_deref(),
            Some("wss://vesper.tailnet.ts.net:8091/ws?cols=1&rows=1")
        );
        assert_eq!(
            socket_url(Some("http"), Some("::1"), 8092, 80, 24).as_deref(),
            Some("ws://[::1]:8092/ws?cols=80&rows=24")
        );
        assert_eq!(socket_url(Some("http"), Some("127.0.0.1"), 0, 80, 24), None);

        assert_eq!(
            origin(Some("HTTP"), Some("127.0.0.1"), Some(43117)).as_deref(),
            Some("http://127.0.0.1:43117")
        );
        assert_eq!(
            origin(Some("https"), Some("vesper.example.com"), None).as_deref(),
            Some("https://vesper.example.com")
        );
        assert_eq!(
            resize_message(132, 0),
            r#"{"type":"resize","cols":132,"rows":1}"#
        );
    }

    #[test]
    fn snapshot_markdown_and_step_into_run() {
        assert_eq!(
            snapshot_filename(1_794_809_730),
            "dev-terminal-20261116-061530.md"
        );
        let md = snapshot_markdown(
            &["$ ls".to_string(), "vesper".to_string()],
            Some("vesper"),
            120,
            36,
            1_794_809_730_000,
        );
        assert!(md.starts_with(
            "# Dev terminal snapshot\n\n- Captured: 2026-11-16T06:15:30.000Z\n- Size: 120x36\n"
        ));
        assert!(md.contains("## Selected text\n\n```\nvesper\n```"));
        assert_eq!(fence("a ``` b"), "````\na ``` b\n````");

        assert_eq!(short_sha("9f3a1bcdef123456"), "9f3a1bc");
        assert_eq!(
            edited_summary(&[
                EditedFileStat {
                    additions: 11,
                    deletions: 3
                },
                EditedFileStat {
                    additions: 4,
                    deletions: 0
                },
            ]),
            "2 files · +15 −3"
        );
        assert_eq!(edited_summary(&[]), "Clean working tree");
    }
}
