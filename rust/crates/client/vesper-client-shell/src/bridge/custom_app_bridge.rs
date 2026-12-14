//! Custom App sandboxed iframe & host bridge logic (`Native/CustomApps/CustomAppBridgeLogic.swift`).

use std::collections::HashMap;

use serde_json::Value;

use super::common::{
    BRIDGE_RESERVED_SLUGS, is_uuid, parse_url, percent_decode, validate_slug_with_reserved,
};
use super::custom_app_os::sanitize_extensions_slice;

pub const MAX_BRIDGE_URL_CHARS: usize = 4_000;
pub const MAX_OS_NOTIFY_TITLE_CHARS: usize = 120;
pub const MAX_OS_NOTIFY_SUBTITLE_CHARS: usize = 120;
pub const MAX_OS_NOTIFY_BODY_CHARS: usize = 500;
pub const MAX_OS_CLIPBOARD_CHARS: usize = 1_000_000;
pub const MAX_OS_FILE_PICKER_TITLE_CHARS: usize = 120;
pub const MAX_ASK_DOCK_PROMPT_CHARS: usize = 4_000;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrCustomAppNavSpec {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrVideoProvider {
    Youtube,
    Twitch,
    Local,
    Hls,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrVideoEmbed {
    pub provider: ShBrVideoProvider,
    pub embed_url: String,
    pub external_url: String,
    pub title_fallback: String,
    pub stream_id: Option<String>,
    pub relay_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrCustomAppBridgeOrigin {
    pub scheme: String,
    pub host: String,
    pub port: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrNavigationDecision {
    Allow,
    Cancel,
    OpenExternally { url: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrAskDockDecision {
    RequireUserConfirmation { prompt: String },
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrSqlStatement {
    pub query: String,
    pub params_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrCustomAppBridgeMessage {
    Sql {
        id: String,
        query: String,
        params_json: String,
    },
    SqlBatch {
        id: String,
        statements: Vec<ShBrSqlStatement>,
    },
    Api {
        id: String,
        method: String,
        path: String,
        body_json: Option<String>,
    },
    Mcp {
        id: String,
        connector: String,
        tool: String,
        arguments_json: String,
    },
    Image {
        id: String,
        url: String,
    },
    OsNotify {
        id: String,
        title: String,
        subtitle: Option<String>,
        body: Option<String>,
        silent: bool,
    },
    OsClipboardRead {
        id: String,
    },
    OsClipboardWrite {
        id: String,
        text: String,
    },
    OsFilePick {
        id: String,
        multiple: bool,
        extensions: Vec<String>,
        title: Option<String>,
    },
    WsOpen {
        conn_id: String,
        url: String,
        protocols: Vec<String>,
    },
    WsSend {
        conn_id: String,
        data: String,
    },
    WsClose {
        conn_id: String,
        code: Option<i64>,
        reason: Option<String>,
    },
    SetNav {
        items: Vec<ShBrCustomAppNavSpec>,
        active_id: Option<String>,
    },
    AskDock {
        prompt: String,
    },
    OpenUrl {
        url: String,
    },
    PlayVideo {
        url: String,
        title: Option<String>,
        theater: Option<bool>,
        side_panel: bool,
        external_url: Option<String>,
    },
    AppError {
        message: String,
    },
    PlayerClosed,
    PlayerTheaterChanged {
        theater: bool,
    },
}

// MARK: - Slug & Input Validation

#[uniffi::export]
pub fn sh_br_ca_validate_slug(slug: String) -> Option<String> {
    validate_slug_with_reserved(&slug, BRIDGE_RESERVED_SLUGS)
}

#[uniffi::export]
pub fn sh_br_ca_is_valid_nix_package(name: String) -> bool {
    if name == "." || name == ".." || name.contains("..") {
        return false;
    }
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'+' | b'-'))
}

#[uniffi::export]
pub fn sh_br_ca_is_valid_mount_name(name: String) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 48
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}

#[uniffi::export]
pub fn sh_br_ca_is_valid_host_mount_path(path: String) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.starts_with('/') || (trimmed.starts_with("~/") && trimmed.chars().count() > 2)
}

#[uniffi::export]
pub fn sh_br_ca_format_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 B".to_string();
    }
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        let kb = bytes as f64 / 1024.0;
        let s = format!("{kb:.1}").replace(".0", "");
        return format!("{s} KB");
    }
    let mb = bytes as f64 / (1024.0 * 1024.0);
    format!("{mb:.1} MB")
}

// MARK: - Theme CSS Variables

#[uniffi::export]
pub fn sh_br_ca_theme_vars(
    is_dark: bool,
    colors: HashMap<String, String>,
) -> HashMap<String, String> {
    let pick = |key: &str, fallback: &str| -> String {
        colors
            .get(key)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .unwrap_or(fallback)
            .to_string()
    };
    let surface_raised_fallback = pick("surface", if is_dark { "#242320" } else { "#ffffff" });
    HashMap::from([
        (
            "--bg".into(),
            pick("bg", if is_dark { "#141413" } else { "#faf9f6" }),
        ),
        (
            "--surface".into(),
            pick("surface", if is_dark { "#1c1b19" } else { "#ffffff" }),
        ),
        (
            "--surface-raised".into(),
            pick("surfaceRaised", &surface_raised_fallback),
        ),
        (
            "--surface-sunken".into(),
            pick("surfaceSunken", if is_dark { "#10100f" } else { "#f3f2ee" }),
        ),
        (
            "--fg".into(),
            pick("text", if is_dark { "#ecebe7" } else { "#1a1917" }),
        ),
        (
            "--fg-2".into(),
            pick("text2", if is_dark { "#c9c8c2" } else { "#3a3834" }),
        ),
        (
            "--fg-secondary".into(),
            pick("textSecondary", if is_dark { "#a09f99" } else { "#5e5c56" }),
        ),
        (
            "--fg-tertiary".into(),
            pick("textTertiary", if is_dark { "#76756f" } else { "#86847d" }),
        ),
        (
            "--border".into(),
            pick(
                "border",
                if is_dark {
                    "rgba(255,255,255,0.12)"
                } else {
                    "rgba(0,0,0,0.10)"
                },
            ),
        ),
        (
            "--border-subtle".into(),
            pick(
                "borderSubtle",
                if is_dark {
                    "rgba(255,255,255,0.08)"
                } else {
                    "rgba(0,0,0,0.06)"
                },
            ),
        ),
        (
            "--border-strong".into(),
            pick(
                "borderStrong",
                if is_dark {
                    "rgba(255,255,255,0.18)"
                } else {
                    "rgba(0,0,0,0.18)"
                },
            ),
        ),
        ("--accent".into(), pick("accent", "#7c5cff")),
        (
            "--accent-soft".into(),
            pick("accentSoft", "rgba(124,92,255,0.16)"),
        ),
        ("--on-accent".into(), pick("textOnAccent", "#ffffff")),
        (
            "--hover".into(),
            pick(
                "hover",
                if is_dark {
                    "rgba(255,255,255,0.06)"
                } else {
                    "rgba(0,0,0,0.04)"
                },
            ),
        ),
        (
            "--selected".into(),
            pick(
                "selected",
                if is_dark {
                    "rgba(255,255,255,0.10)"
                } else {
                    "rgba(0,0,0,0.07)"
                },
            ),
        ),
        (
            "--font-sans".into(),
            "-apple-system, BlinkMacSystemFont, \"Inter\", system-ui, sans-serif".into(),
        ),
        (
            "--font-mono".into(),
            "ui-monospace, \"SF Mono\", Menlo, monospace".into(),
        ),
    ])
}

#[uniffi::export]
pub fn sh_br_ca_format_theme_vars_css(vars: HashMap<String, String>) -> String {
    format_theme_vars_css_ref(&vars)
}

fn format_theme_vars_css_ref(vars: &HashMap<String, String>) -> String {
    let mut keys: Vec<&String> = vars.keys().filter(|k| k.starts_with("--")).collect();
    keys.sort();
    let mut lines = Vec::new();
    for key in keys {
        if let Some(raw) = vars.get(key) {
            let safe: String = raw
                .chars()
                .map(|c| match c {
                    ';' | '{' | '}' | '\n' | '\r' => ' ',
                    other => other,
                })
                .collect();
            let trimmed = safe.trim();
            if !trimmed.is_empty() {
                lines.push(format!("  {key}: {trimmed};"));
            }
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!(":root {{\n{}\n}}", lines.join("\n"))
    }
}

// MARK: - Sandboxed srcDoc + Host Container HTML

fn escape_close_tag(text: &str, tag_name: &str) -> String {
    let needle = format!("</{}", tag_name.to_ascii_lowercase());
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find(&needle) {
        let pos = search_from + rel;
        out.push_str(&text[last..pos]);
        out.push_str("<\\/");
        out.push_str(tag_name);
        last = pos + needle.len();
        search_from = last;
    }
    out.push_str(&text[last..]);
    out
}

fn encode_json_string(s: &str) -> String {
    let encoded = serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string());
    escape_close_tag(&encoded, "script")
}

fn escape_html_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[uniffi::export]
pub fn sh_br_ca_build_src_doc(
    slug: String,
    seq: i64,
    bundle_js: String,
    bundle_css: Option<String>,
    theme_vars: HashMap<String, String>,
) -> String {
    let css = escape_close_tag(bundle_css.as_deref().unwrap_or(""), "style");
    let js = escape_close_tag(&bundle_js, "script");
    let vars_css = format_theme_vars_css_ref(&theme_vars);
    let meta_json = serde_json::json!({ "slug": slug, "seq": seq })
        .to_string()
        .replace('<', "\\u003c");

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; media-src blob:; font-src data:;" />
<style>
{vars_css}
*, *::before, *::after {{ box-sizing: border-box; }}
html, body, #root {{ min-height: 100%; }}
body {{
  margin: 0;
  background: var(--bg, #141413);
  color: var(--fg, #ecebe7);
  font-family: var(--font-sans, system-ui, -apple-system, sans-serif);
  font-size: 14px;
  line-height: 1.45;
  -webkit-font-smoothing: antialiased;
}}
button, input, select, textarea {{ font: inherit; color: inherit; }}
</style>
<style>{css}</style>
<script>
(function () {{
  window.__VESPER_APP__ = {meta_json};
  function sendErr(err) {{
    var msg = err && (err.message || (err.reason && (err.reason.message || String(err.reason)))) || String(err || "Unknown error");
    window.parent.postMessage({{ channel: "vesper:custom-app", id: "", type: "app-error", payload: {{ message: String(msg) }} }}, "*");
  }}
  window.addEventListener("error", function (e) {{ sendErr(e.error || e.message); }});
  window.addEventListener("unhandledrejection", function (e) {{ sendErr(e.reason); }});
  window.addEventListener("message", function (e) {{
    var m = e && e.data;
    if (!m || typeof m !== "object" || m.type !== "vesper:theme" || !m.vars || typeof m.vars !== "object") return;
    var root = document.documentElement;
    for (var k in m.vars) {{
      if (Object.prototype.hasOwnProperty.call(m.vars, k) && k.indexOf("--") === 0 && typeof m.vars[k] === "string") {{
        root.style.setProperty(k, m.vars[k]);
      }}
    }}
  }});
}})();
</script>
</head>
<body>
<div id="root"></div>
<script type="module">
{js}
</script>
</body>
</html>"#
    )
}

#[uniffi::export(default(bridge_token = None))]
pub fn sh_br_ca_build_host_html(
    _slug: String,
    name: String,
    src_doc: String,
    theme_vars: HashMap<String, String>,
    bridge_token: Option<String>,
) -> String {
    let vars_css = format_theme_vars_css_ref(&theme_vars);
    let src_doc_json = encode_json_string(&src_doc);
    let title_esc = escape_html_attr(&name);
    let bridge_token_json = bridge_token
        .as_deref()
        .map(encode_json_string)
        .unwrap_or_else(|| "null".to_string());

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<style>
{vars_css}
*, *::before, *::after {{ box-sizing: border-box; }}
html, body {{ margin: 0; padding: 0; width: 100%; height: 100%; overflow: hidden; background: var(--bg, #141413); color: var(--fg, #ecebe7); font-family: var(--font-sans, -apple-system, sans-serif); font-size: 13px; }}
#layout {{ display: flex; flex-direction: column; width: 100%; height: 100%; }}
#layout.side-panel {{ flex-direction: row; }}
#player {{ display: none; flex: none; flex-direction: column; border-bottom: 1px solid var(--border-subtle); background: var(--bg); }}
#player.open {{ display: flex; }}
#player.theater {{ background: #000; }}
#layout.side-panel #player.open {{ flex: 1; min-width: 0; border-bottom: 0; background: #000; }}
#player-stage-wrap {{ display: flex; align-items: center; justify-content: center; background: #000; padding: 12px 16px 0; }}
#player.theater #player-stage-wrap, #layout.side-panel #player-stage-wrap {{ padding: 0; }}
#layout.side-panel #player-stage-wrap {{ flex: 1; min-height: 0; }}
#player-box {{ position: relative; width: 100%; aspect-ratio: 16 / 9; max-width: calc(56dvh * 16 / 9); background: #000; }}
#player.theater #player-box {{ max-width: calc((100dvh - 7rem) * 16 / 9); }}
#player-box video, #player-box iframe {{ position: absolute; inset: 0; width: 100%; height: 100%; border: 0; }}
#player-overlay {{ position: absolute; inset: 0; display: none; align-items: center; justify-content: center; background: rgba(0,0,0,0.78); color: #fff; padding: 24px; text-align: center; }}
#player-action {{ position: absolute; left: 12px; top: 12px; display: none; border: 0; border-radius: 8px; background: rgba(0,0,0,0.82); color: #fff; padding: 6px 12px; font-weight: 600; cursor: pointer; }}
#player-bar {{ display: flex; align-items: center; gap: 8px; padding: 8px 16px; background: var(--bg); }}
#player-title {{ flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 13px; font-weight: 600; margin: 0; }}
.pbtn {{ height: 28px; padding: 0 10px; border-radius: 999px; border: 1px solid var(--border-strong); background: transparent; color: var(--fg-secondary); font-size: 12px; font-weight: 500; cursor: pointer; text-decoration: none; display: inline-flex; align-items: center; gap: 4px; }}
.pbtn:hover {{ background: var(--hover); color: var(--fg); }}
.pbtn.active {{ border-color: var(--accent); background: var(--accent-soft); color: var(--fg); }}
#app {{ flex: 1; width: 100%; height: 100%; border: 0; background: var(--bg); }}
#layout.side-panel #app {{ flex: none; width: 340px; height: 100%; border-left: 1px solid var(--border-subtle); }}
#layout.side-panel.side-hidden #app {{ display: none; }}
</style>
</head>
<body>
<div id="layout">
  <section id="player" aria-label="Video player">
    <div id="player-stage-wrap">
      <div id="player-box">
        <div id="player-slot"></div>
        <div id="player-overlay"></div>
        <button id="player-action" type="button"></button>
      </div>
    </div>
    <div id="player-bar">
      <h2 id="player-title"></h2>
      <button id="btn-airplay" class="pbtn" type="button" style="display:none">AirPlay</button>
      <a id="btn-ext" class="pbtn" target="_blank" rel="noopener noreferrer" style="display:none">Open link</a>
      <button id="btn-side" class="pbtn" type="button" style="display:none">Hide chat</button>
      <button id="btn-theater" class="pbtn" type="button">Theater</button>
      <button id="btn-close" class="pbtn" type="button" title="Close (Esc)">✕</button>
    </div>
  </section>
  <iframe id="app" sandbox="allow-scripts" allow="fullscreen" referrerpolicy="no-referrer" title="{title_esc}"></iframe>
</div>
<script>
(function () {{
  var frame = document.getElementById("app");
  var layout = document.getElementById("layout");
  var playerEl = document.getElementById("player");
  var slotEl = document.getElementById("player-slot");
  var overlayEl = document.getElementById("player-overlay");
  var actionBtn = document.getElementById("player-action");
  var titleEl = document.getElementById("player-title");
  var airPlayBtn = document.getElementById("btn-airplay");
  var extLink = document.getElementById("btn-ext");
  var sideBtn = document.getElementById("btn-side");
  var theaterBtn = document.getElementById("btn-theater");
  var closeBtn = document.getElementById("btn-close");
  var wsConns = new Map();
  var playerOpen = false, theater = false, sideAvailable = false, sideOpen = true;
  var activeVideoEl = null;
  var bridgeToken = {bridge_token_json};

  function postSwift(obj) {{
    if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.vesperCustomApp) {{
      if (bridgeToken && obj && typeof obj === "object") {{
        var wrapped = Object.assign({{}}, obj, {{ bridgeToken: bridgeToken }});
        window.webkit.messageHandlers.vesperCustomApp.postMessage(wrapped);
      }} else {{
        window.webkit.messageHandlers.vesperCustomApp.postMessage(obj);
      }}
    }}
  }}
  function postToFrame(msg, transfer) {{
    if (frame && frame.contentWindow) {{
      frame.contentWindow.postMessage(msg, "*", transfer);
    }}
  }}
  function syncPlayerState() {{
    var sideLayout = playerOpen && theater && sideAvailable;
    playerEl.classList.toggle("open", playerOpen);
    playerEl.classList.toggle("theater", theater);
    layout.classList.toggle("side-panel", sideLayout);
    layout.classList.toggle("side-hidden", sideLayout && !sideOpen);
    theaterBtn.classList.toggle("active", theater);
    sideBtn.style.display = (playerOpen && theater && sideAvailable) ? "inline-flex" : "none";
    sideBtn.textContent = sideOpen ? "Hide chat" : "Show chat";
    sideBtn.classList.toggle("active", sideOpen);
    postToFrame({{ type: "vesper:player", open: playerOpen, theater: theater, sidePanel: sideLayout && sideOpen }});
  }}
  function cleanupMedia() {{
    if (activeVideoEl) {{
      try {{ activeVideoEl.pause(); activeVideoEl.removeAttribute("src"); activeVideoEl.load(); }} catch (_) {{}}
      activeVideoEl = null;
    }}
    slotEl.innerHTML = "";
    overlayEl.style.display = "none";
    actionBtn.style.display = "none";
    airPlayBtn.style.display = "none";
    airPlayBtn.classList.remove("active");
    airPlayBtn.textContent = "AirPlay";
  }}
  function closePlayer(notifySwift) {{
    cleanupMedia();
    playerOpen = false;
    sideAvailable = false;
    syncPlayerState();
    if (notifySwift) postSwift({{ channel: "vesper:custom-app", id: "", type: "player-closed", payload: {{}} }});
  }}
  closeBtn.addEventListener("click", function () {{ closePlayer(true); }});
  theaterBtn.addEventListener("click", function () {{
    theater = !theater;
    syncPlayerState();
    postSwift({{ channel: "vesper:custom-app", id: "", type: "player-theater", payload: {{ theater: theater }} }});
  }});
  sideBtn.addEventListener("click", function () {{ sideOpen = !sideOpen; syncPlayerState(); }});
  airPlayBtn.addEventListener("click", function () {{
    if (activeVideoEl && activeVideoEl.webkitShowPlaybackTargetPicker) activeVideoEl.webkitShowPlaybackTargetPicker();
  }});
  window.addEventListener("keydown", function (e) {{
    if (e.metaKey || e.ctrlKey || e.altKey || document.fullscreenElement) return;
    if (e.key === "Escape" && playerOpen) {{
      e.preventDefault();
      if (theater) {{ theater = false; syncPlayerState(); postSwift({{ channel: "vesper:custom-app", id: "", type: "player-theater", payload: {{ theater: false }} }}); }}
      else closePlayer(true);
    }} else if ((e.key === "t" || e.key === "T") && playerOpen) {{
      e.preventDefault();
      theater = !theater;
      syncPlayerState();
      postSwift({{ channel: "vesper:custom-app", id: "", type: "player-theater", payload: {{ theater: theater }} }});
    }}
  }});

  window.addEventListener("message", function (e) {{
    if (!frame || e.source !== frame.contentWindow) return;
    var d = e.data;
    if (!d || typeof d !== "object" || d.channel !== "vesper:custom-app") return;
    postSwift(d);
  }});

  window.__vesperHost = {{
    postToFrame: function (msg) {{ postToFrame(msg); }},
    setTheme: function (vars) {{
      var root = document.documentElement;
      for (var k in vars) {{ if (k.indexOf("--") === 0) root.style.setProperty(k, vars[k]); }}
      postToFrame({{ type: "vesper:theme", vars: vars }});
    }},
    setNavActive: function (id) {{ postToFrame({{ type: "vesper:nav-select", id: id }}); }},
    emitSSE: function (ev) {{ postToFrame({{ type: "vesper:sse", event: ev }}); }},
    openProxyWS: function (connId, slug, wsUrl, protocols, approved) {{
      if (wsConns.size >= 8 && !wsConns.has(connId)) {{
        postToFrame({{ type: "vesper:ws", connId: connId, event: "error", message: "Too many open WebSocket connections (max 8)" }});
        postToFrame({{ type: "vesper:ws", connId: connId, event: "close", code: 1008, reason: "limit exceeded", wasClean: false }});
        return;
      }}
      var prev = wsConns.get(connId);
      if (prev) {{ try {{ prev.close(1000, "replaced"); }} catch (_) {{}} wsConns.delete(connId); }}
      var params = new URLSearchParams({{ url: wsUrl }});
      if (approved) params.set("approved", "true");
      if (protocols && protocols.length) params.set("protocols", protocols.join(","));
      var proto = window.location.protocol === "https:" ? "wss:" : "ws:";
      var proxyUrl = proto + "//" + window.location.host + "/api/v1/custom-apps/" + encodeURIComponent(slug) + "/ws?" + params.toString();
      try {{
        var ws = (protocols && protocols.length) ? new WebSocket(proxyUrl, protocols) : new WebSocket(proxyUrl);
        wsConns.set(connId, ws);
        ws.addEventListener("open", function () {{ postToFrame({{ type: "vesper:ws", connId: connId, event: "open", protocol: ws.protocol || "" }}); }});
        ws.addEventListener("message", function (ev) {{
          if (typeof ev.data === "string") postToFrame({{ type: "vesper:ws", connId: connId, event: "message", data: ev.data }});
          else if (ev.data instanceof Blob) ev.data.text().then(function (t) {{ postToFrame({{ type: "vesper:ws", connId: connId, event: "message", data: t }}); }});
        }});
        ws.addEventListener("error", function () {{ postToFrame({{ type: "vesper:ws", connId: connId, event: "error", message: "WebSocket connection failed" }}); }});
        ws.addEventListener("close", function (ev) {{
          if (wsConns.get(connId) === ws) wsConns.delete(connId);
          postToFrame({{ type: "vesper:ws", connId: connId, event: "close", code: ev.code || 1000, reason: ev.reason || "", wasClean: ev.wasClean }});
        }});
      }} catch (err) {{
        var msg = err && err.message ? err.message : String(err);
        postToFrame({{ type: "vesper:ws", connId: connId, event: "error", message: msg }});
        postToFrame({{ type: "vesper:ws", connId: connId, event: "close", code: 1006, reason: msg, wasClean: false }});
      }}
    }},
    sendProxyWS: function (connId, data) {{
      var ws = wsConns.get(connId);
      if (ws && ws.readyState === WebSocket.OPEN) ws.send(data);
    }},
    closeProxyWS: function (connId, code, reason) {{
      var ws = wsConns.get(connId);
      if (ws) {{ wsConns.delete(connId); try {{ ws.close(code || 1000, reason || ""); }} catch (_) {{}} }}
    }},
    closeAllWS: function () {{
      wsConns.forEach(function (ws) {{ try {{ ws.close(1001, "app reload"); }} catch (_) {{}} }});
      wsConns.clear();
    }},
    fetchProxyImage: function (reqId, slug, imageUrl, approved) {{
      var params = new URLSearchParams({{ url: imageUrl }});
      if (approved) params.set("approved", "true");
      fetch("/api/v1/custom-apps/" + encodeURIComponent(slug) + "/image?" + params.toString(), {{ credentials: "same-origin" }})
        .then(function (res) {{
          if (!res.ok) {{
            return res.json().catch(function () {{ return {{}}; }}).then(function (j) {{
              postToFrame({{ type: "vesper:response", id: reqId, ok: false, error: (j && j.message) || ("Image request failed (HTTP " + res.status + ")") }});
            }});
          }}
          var mime = (res.headers.get("content-type") || "image/png").split(";")[0].trim();
          return res.arrayBuffer().then(function (bytes) {{
            postToFrame({{ type: "vesper:response", id: reqId, ok: true, data: {{ bytes: bytes, mime: mime }} }}, [bytes]);
          }});
        }})
        .catch(function (err) {{
          postToFrame({{ type: "vesper:response", id: reqId, ok: false, error: (err && err.message) || String(err) }});
        }});
    }},
    playVideo: function (spec) {{
      cleanupMedia();
      titleEl.textContent = spec.title || "";
      if (spec.externalUrl) {{
        extLink.href = spec.externalUrl;
        extLink.textContent = spec.externalLabel || "Open link";
        extLink.style.display = "inline-flex";
      }} else {{
        extLink.style.display = "none";
      }}
      if (spec.provider === "hls" || spec.provider === "local") {{
        var v = document.createElement("video");
        v.controls = true;
        v.playsInline = true;
        v.title = spec.title || "";
        v.setAttribute("x-webkit-airplay", "allow");
        v.disableRemotePlayback = false;
        activeVideoEl = v;
        v.addEventListener("webkitplaybacktargetavailabilitychanged", function (ev) {{
          airPlayBtn.style.display = ev.availability === "available" ? "inline-flex" : "none";
        }});
        v.addEventListener("webkitcurrentplaybacktargetiswirelesschanged", function () {{
          var w = Boolean(v.webkitCurrentPlaybackTargetIsWireless);
          airPlayBtn.classList.toggle("active", w);
          airPlayBtn.textContent = w ? "AirPlaying" : "AirPlay";
        }});
        if (spec.provider === "hls") {{
          v.addEventListener("error", function () {{
            overlayEl.textContent = "Stream playback stopped. Close and reopen it, or switch to the standard player.";
            overlayEl.style.display = "flex";
          }});
          v.addEventListener("playing", function () {{ overlayEl.style.display = "none"; actionBtn.style.display = "none"; }});
        }}
        v.src = spec.embedUrl;
        slotEl.appendChild(v);
        v.load();
        v.muted = false;
        var p = v.play();
        if (p && p.catch) {{
          p.catch(function () {{
            v.muted = true;
            var p2 = v.play();
            if (p2 && p2.then) {{
              p2.then(function () {{
                actionBtn.textContent = "Unmute";
                actionBtn.style.display = "inline-flex";
                actionBtn.onclick = function () {{ v.muted = false; v.play(); actionBtn.style.display = "none"; }};
              }}).catch(function () {{
                actionBtn.textContent = "Play";
                actionBtn.style.display = "inline-flex";
                actionBtn.onclick = function () {{ v.muted = false; v.play(); actionBtn.style.display = "none"; }};
              }});
            }}
          }});
        }}
      }} else {{
        var ifr = document.createElement("iframe");
        ifr.src = spec.embedUrl;
        ifr.title = spec.title || "";
        ifr.allow = "autoplay; encrypted-media; picture-in-picture; fullscreen";
        ifr.allowFullscreen = true;
        ifr.referrerPolicy = "strict-origin-when-cross-origin";
        slotEl.appendChild(ifr);
      }}
      playerOpen = true;
      if (typeof spec.theater === "boolean") theater = spec.theater;
      sideAvailable = Boolean(spec.sidePanel);
      if (sideAvailable) sideOpen = true;
      syncPlayerState();
    }},
    closeVideo: function () {{ closePlayer(false); }}
  }};

  frame.srcdoc = {src_doc_json};
}})();
</script>
</body>
</html>"#
    )
}

// MARK: - URL & Video Embed Resolution

fn parse_safe_url_str(raw: Option<&str>, allowed_schemes: &[&str]) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_BRIDGE_URL_CHARS {
        return None;
    }
    let parsed = parse_url(trimmed)?;
    if parsed.has_userinfo || parsed.host.is_empty() {
        return None;
    }
    if !allowed_schemes
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&parsed.scheme))
    {
        return None;
    }
    Some(trimmed.to_string())
}

#[uniffi::export]
pub fn sh_br_ca_parse_safe_url(
    raw: Option<String>,
    allowed_schemes: Vec<String>,
) -> Option<String> {
    let refs: Vec<&str> = allowed_schemes.iter().map(String::as_str).collect();
    parse_safe_url_str(raw.as_deref(), &refs)
}

#[uniffi::export]
pub fn sh_br_ca_local_media_id(raw: Option<String>) -> Option<String> {
    let s = raw?.trim().to_ascii_lowercase();
    let id = s.strip_prefix("vesper-media:")?;
    if is_uuid(id) {
        Some(id.to_string())
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_br_ca_hls_relay_stream_id(raw: Option<String>) -> Option<String> {
    let s = raw?.trim().to_ascii_lowercase();
    let id = s.strip_prefix("vesper-hls:")?;
    if is_uuid(id) {
        Some(id.to_string())
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_br_ca_local_media_embed(raw_url: String, slug: String) -> Option<ShBrVideoEmbed> {
    let id = sh_br_ca_local_media_id(Some(raw_url))?;
    if validate_slug_with_reserved(&slug, BRIDGE_RESERVED_SLUGS).is_some() {
        return None;
    }
    Some(ShBrVideoEmbed {
        provider: ShBrVideoProvider::Local,
        embed_url: format!("/api/v1/custom-apps/{slug}/media/{id}/content"),
        external_url: String::new(),
        title_fallback: "Downloaded video".to_string(),
        stream_id: None,
        relay_id: None,
    })
}

const YT_HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtube-nocookie.com",
    "www.youtube-nocookie.com",
    "youtu.be",
    "www.youtu.be",
];

const TWITCH_HOSTS: &[&str] = &[
    "twitch.tv",
    "www.twitch.tv",
    "m.twitch.tv",
    "clips.twitch.tv",
];

const TWITCH_RESERVED: &[&str] = &[
    "directory",
    "videos",
    "downloads",
    "jobs",
    "p",
    "settings",
    "subscriptions",
    "wallet",
    "inventory",
    "drops",
    "search",
    "turbo",
    "login",
    "signup",
    "friends",
    "messages",
    "moderator",
    "popout",
    "embed",
    "u",
];

fn parse_query_first_wins(query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(q) = query else { return map };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            let dk = percent_decode(k).unwrap_or_else(|| k.to_string());
            let dv = percent_decode(v).unwrap_or_else(|| v.to_string());
            map.entry(dk).or_insert(dv);
        }
    }
    map
}

fn parse_timestamp_seconds(raw: Option<&str>) -> Option<i64> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    let stripped_s = s.strip_suffix('s').unwrap_or(s);
    if !stripped_s.is_empty() && stripped_s.bytes().all(|b| b.is_ascii_digit()) {
        return stripped_s.parse::<i64>().ok();
    }
    // ^(?:(\d+)h)?(?:(\d+)m)?(?:(\d+)s)?$
    let mut rest = s;
    let mut total: i64 = 0;
    for (unit, mult) in [('h', 3600i64), ('m', 60i64), ('s', 1i64)] {
        if let Some(idx) = rest.find(unit) {
            let num_part = &rest[..idx];
            if num_part.is_empty() || !num_part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let val: i64 = num_part.parse().ok()?;
            total += val * mult;
            rest = &rest[idx + 1..];
        }
    }
    if !rest.is_empty() {
        return None;
    }
    if total > 0 { Some(total) } else { None }
}

#[uniffi::export(default(parent_host = "localhost"))]
pub fn sh_br_ca_resolve_video_embed(
    raw_url: String,
    parent_host: String,
) -> Option<ShBrVideoEmbed> {
    let safe = parse_safe_url_str(Some(&raw_url), &["https", "http"])?;
    let parsed = parse_url(&safe)?;
    let host = parsed.host.to_ascii_lowercase();
    let segments: Vec<&str> = parsed.path.split('/').filter(|s| !s.is_empty()).collect();
    let query = parse_query_first_wins(parsed.query.as_deref());

    if YT_HOSTS.contains(&host.as_str()) {
        let id = if host.ends_with("youtu.be") {
            segments.first().copied().unwrap_or("")
        } else if parsed.path == "/watch" {
            query.get("v").map(String::as_str).unwrap_or("")
        } else if segments.len() >= 2 && matches!(segments[0], "shorts" | "live" | "embed") {
            segments[1]
        } else {
            ""
        };
        let valid_id = id.len() == 11
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid_id {
            return None;
        }
        let start = parse_timestamp_seconds(
            query
                .get("t")
                .or_else(|| query.get("start"))
                .map(String::as_str),
        );
        let start_suffix = start
            .filter(|&v| v > 0)
            .map(|v| format!("&start={v}"))
            .unwrap_or_default();
        let ext_suffix = start
            .filter(|&v| v > 0)
            .map(|v| format!("&t={v}s"))
            .unwrap_or_default();
        return Some(ShBrVideoEmbed {
            provider: ShBrVideoProvider::Youtube,
            embed_url: format!(
                "https://www.youtube-nocookie.com/embed/{id}?autoplay=1&rel=0{start_suffix}"
            ),
            external_url: format!("https://www.youtube.com/watch?v={id}{ext_suffix}"),
            title_fallback: "YouTube video".to_string(),
            stream_id: None,
            relay_id: None,
        });
    }

    if TWITCH_HOSTS.contains(&host.as_str()) {
        let parent_ok = !parent_host.is_empty()
            && parent_host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
        let parent = if parent_ok {
            parent_host.as_str()
        } else {
            "localhost"
        };
        let is_clip_slug = |s: &str| {
            (4..=120).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        };
        let is_channel = |s: &str| {
            (2..=25).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        };
        if host == "clips.twitch.tv"
            && let Some(&slug) = segments.first()
            && is_clip_slug(slug)
        {
            return Some(ShBrVideoEmbed {
                provider: ShBrVideoProvider::Twitch,
                embed_url: format!(
                    "https://clips.twitch.tv/embed?clip={slug}&parent={parent}&autoplay=true"
                ),
                external_url: safe,
                title_fallback: "Twitch clip".to_string(),
                stream_id: None,
                relay_id: None,
            });
        }
        if segments.len() == 3
            && segments[1] == "clip"
            && is_channel(segments[0])
            && is_clip_slug(segments[2])
        {
            let slug = segments[2];
            return Some(ShBrVideoEmbed {
                provider: ShBrVideoProvider::Twitch,
                embed_url: format!(
                    "https://clips.twitch.tv/embed?clip={slug}&parent={parent}&autoplay=true"
                ),
                external_url: safe,
                title_fallback: "Twitch clip".to_string(),
                stream_id: None,
                relay_id: None,
            });
        }
        if segments.len() == 2
            && segments[0] == "videos"
            && (4..=16).contains(&segments[1].len())
            && segments[1].bytes().all(|b| b.is_ascii_digit())
        {
            let vod = segments[1];
            return Some(ShBrVideoEmbed {
                provider: ShBrVideoProvider::Twitch,
                embed_url: format!(
                    "https://player.twitch.tv/?video={vod}&parent={parent}&autoplay=true"
                ),
                external_url: format!("https://www.twitch.tv/videos/{vod}"),
                title_fallback: "Twitch video".to_string(),
                stream_id: None,
                relay_id: None,
            });
        }
        if segments.len() == 1 && is_channel(segments[0]) {
            let lower = segments[0].to_ascii_lowercase();
            if !TWITCH_RESERVED.contains(&lower.as_str()) {
                return Some(ShBrVideoEmbed {
                    provider: ShBrVideoProvider::Twitch,
                    embed_url: format!(
                        "https://player.twitch.tv/?channel={lower}&parent={parent}&autoplay=true"
                    ),
                    external_url: format!("https://www.twitch.tv/{lower}"),
                    title_fallback: format!("{} on Twitch", segments[0]),
                    stream_id: None,
                    relay_id: None,
                });
            }
        }
    }

    None
}

#[uniffi::export]
pub fn sh_br_ca_external_link_label(provider: ShBrVideoProvider, external_url: String) -> String {
    match provider {
        ShBrVideoProvider::Youtube => return "Open on YouTube".to_string(),
        ShBrVideoProvider::Twitch => return "Open on Twitch".to_string(),
        ShBrVideoProvider::Local | ShBrVideoProvider::Hls => {}
    }
    if let Some(parsed) = parse_url(&external_url) {
        let host = parsed.host.to_ascii_lowercase();
        if host == "twitch.tv" || host.ends_with(".twitch.tv") {
            return "Open on Twitch".to_string();
        }
        if host == "youtube.com" || host.ends_with(".youtube.com") || host == "youtu.be" {
            return "Open on YouTube".to_string();
        }
    }
    "Open link".to_string()
}

// MARK: - Bridge Message Parsing

fn prefix_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

#[uniffi::export]
pub fn sh_br_ca_parse_bridge_message(
    json: String,
    expected_token: Option<String>,
) -> Option<ShBrCustomAppBridgeMessage> {
    let val: Value = serde_json::from_str(&json).ok()?;
    let dict = val.as_object()?;
    if dict.get("channel").and_then(Value::as_str) != Some("vesper:custom-app") {
        return None;
    }
    let msg_type = dict.get("type").and_then(Value::as_str)?;
    if let Some(expected) = expected_token.as_deref() {
        if expected.is_empty() {
            return None;
        }
        if dict.get("bridgeToken").and_then(Value::as_str) != Some(expected) {
            return None;
        }
    }
    let id = dict
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let empty_map = serde_json::Map::new();
    let payload = dict
        .get("payload")
        .and_then(Value::as_object)
        .unwrap_or(&empty_map);

    match msg_type {
        "sql" => {
            if id.is_empty() {
                return None;
            }
            let query = payload.get("query").and_then(Value::as_str)?.to_string();
            let params_val = payload
                .get("params")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let params_json = serde_json::to_string(&params_val).ok()?;
            Some(ShBrCustomAppBridgeMessage::Sql {
                id,
                query,
                params_json,
            })
        }
        "sql-batch" => {
            if id.is_empty() {
                return None;
            }
            let raw_stmts = payload.get("statements").and_then(Value::as_array)?;
            if raw_stmts.is_empty() {
                return None;
            }
            let mut statements = Vec::with_capacity(raw_stmts.len());
            for item in raw_stmts {
                let obj = item.as_object()?;
                let query = obj.get("query").and_then(Value::as_str)?.to_string();
                let params_json = obj
                    .get("params")
                    .and_then(Value::as_array)
                    .and_then(|arr| serde_json::to_string(arr).ok());
                statements.push(ShBrSqlStatement { query, params_json });
            }
            Some(ShBrCustomAppBridgeMessage::SqlBatch { id, statements })
        }
        "api" => {
            if id.is_empty() {
                return None;
            }
            let path = payload.get("path").and_then(Value::as_str)?.to_string();
            let method = payload
                .get("method")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_uppercase())
                .unwrap_or_else(|| "GET".to_string());
            let body_json = payload
                .get("body")
                .and_then(|v| serde_json::to_string(v).ok());
            Some(ShBrCustomAppBridgeMessage::Api {
                id,
                method,
                path,
                body_json,
            })
        }
        "mcp" => {
            if id.is_empty() {
                return None;
            }
            let connector = payload
                .get("connector")
                .and_then(Value::as_str)?
                .to_string();
            let tool = payload.get("tool").and_then(Value::as_str)?.to_string();
            let args = payload
                .get("arguments")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let arguments_json = serde_json::to_string(&Value::Object(args)).ok()?;
            Some(ShBrCustomAppBridgeMessage::Mcp {
                id,
                connector,
                tool,
                arguments_json,
            })
        }
        "image" => {
            if id.is_empty() {
                return None;
            }
            let url = parse_safe_url_str(payload.get("url").and_then(Value::as_str), &["https"])?;
            Some(ShBrCustomAppBridgeMessage::Image { id, url })
        }
        "os-notify" => {
            if id.is_empty() {
                return None;
            }
            let raw_title = payload.get("title").and_then(Value::as_str)?;
            let title = prefix_chars(raw_title.trim(), MAX_OS_NOTIFY_TITLE_CHARS);
            if title.is_empty() {
                return None;
            }
            let subtitle = payload
                .get("subtitle")
                .and_then(Value::as_str)
                .map(|s| prefix_chars(s.trim(), MAX_OS_NOTIFY_SUBTITLE_CHARS))
                .filter(|s| !s.is_empty());
            let body = payload
                .get("body")
                .and_then(Value::as_str)
                .map(|s| prefix_chars(s.trim(), MAX_OS_NOTIFY_BODY_CHARS))
                .filter(|s| !s.is_empty());
            let silent = payload
                .get("silent")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(ShBrCustomAppBridgeMessage::OsNotify {
                id,
                title,
                subtitle,
                body,
                silent,
            })
        }
        "os-clipboard-read" => {
            if id.is_empty() {
                return None;
            }
            Some(ShBrCustomAppBridgeMessage::OsClipboardRead { id })
        }
        "os-clipboard-write" => {
            if id.is_empty() {
                return None;
            }
            let text = payload.get("text").and_then(Value::as_str)?;
            if text.chars().count() > MAX_OS_CLIPBOARD_CHARS {
                return None;
            }
            Some(ShBrCustomAppBridgeMessage::OsClipboardWrite {
                id,
                text: text.to_string(),
            })
        }
        "os-file-pick" => {
            if id.is_empty() {
                return None;
            }
            let raw_exts: Vec<String> = payload
                .get("extensions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let extensions = sanitize_extensions_slice(&raw_exts);
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .map(|s| prefix_chars(s.trim(), MAX_OS_FILE_PICKER_TITLE_CHARS))
                .filter(|s| !s.is_empty());
            let multiple = payload
                .get("multiple")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(ShBrCustomAppBridgeMessage::OsFilePick {
                id,
                multiple,
                extensions,
                title,
            })
        }
        "ws-open" => {
            let conn_id = payload.get("connId").and_then(Value::as_str)?;
            if conn_id.is_empty() {
                return None;
            }
            let url = parse_safe_url_str(payload.get("url").and_then(Value::as_str), &["wss"])?;
            let protocols = payload
                .get("protocols")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .map(|v| v.as_str().map(String::from))
                        .collect::<Option<Vec<String>>>()
                })
                .unwrap_or_default();
            Some(ShBrCustomAppBridgeMessage::WsOpen {
                conn_id: conn_id.to_string(),
                url,
                protocols,
            })
        }
        "ws-send" => {
            let conn_id = payload.get("connId").and_then(Value::as_str)?;
            if conn_id.is_empty() {
                return None;
            }
            let data = payload.get("data").and_then(Value::as_str)?.to_string();
            Some(ShBrCustomAppBridgeMessage::WsSend {
                conn_id: conn_id.to_string(),
                data,
            })
        }
        "ws-close" => {
            let conn_id = payload.get("connId").and_then(Value::as_str)?;
            if conn_id.is_empty() {
                return None;
            }
            let code = payload.get("code").and_then(Value::as_i64);
            let reason = payload
                .get("reason")
                .and_then(Value::as_str)
                .map(String::from);
            Some(ShBrCustomAppBridgeMessage::WsClose {
                conn_id: conn_id.to_string(),
                code,
                reason,
            })
        }
        "set-nav" => {
            let items: Vec<ShBrCustomAppNavSpec> = payload
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| {
                            let o = v.as_object()?;
                            let iid = o.get("id").and_then(Value::as_str)?;
                            let label = o.get("label").and_then(Value::as_str)?;
                            if iid.is_empty() || label.is_empty() {
                                return None;
                            }
                            Some(ShBrCustomAppNavSpec {
                                id: iid.to_string(),
                                label: label.to_string(),
                                icon: o.get("icon").and_then(Value::as_str).map(String::from),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let active_id = payload
                .get("activeId")
                .and_then(Value::as_str)
                .map(String::from);
            Some(ShBrCustomAppBridgeMessage::SetNav { items, active_id })
        }
        "ask-dock" => {
            let raw_prompt = payload.get("prompt").and_then(Value::as_str)?;
            let prompt = sanitize_ask_dock_prompt_str(raw_prompt)?;
            Some(ShBrCustomAppBridgeMessage::AskDock { prompt })
        }
        "open-url" => {
            let url = parse_safe_url_str(
                payload.get("url").and_then(Value::as_str),
                &["https", "http"],
            )?;
            Some(ShBrCustomAppBridgeMessage::OpenUrl { url })
        }
        "play-video" => {
            let url = payload.get("url").and_then(Value::as_str)?;
            if url.trim().is_empty() {
                return None;
            }
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let external_url = parse_safe_url_str(
                payload.get("externalUrl").and_then(Value::as_str),
                &["https", "http"],
            );
            Some(ShBrCustomAppBridgeMessage::PlayVideo {
                url: url.to_string(),
                title,
                theater: payload.get("theater").and_then(Value::as_bool),
                side_panel: payload
                    .get("sidePanel")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                external_url,
            })
        }
        "app-error" => {
            let message = payload
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Unknown error")
                .to_string();
            Some(ShBrCustomAppBridgeMessage::AppError { message })
        }
        "player-closed" => Some(ShBrCustomAppBridgeMessage::PlayerClosed),
        "player-theater" => Some(ShBrCustomAppBridgeMessage::PlayerTheaterChanged {
            theater: payload
                .get("theater")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        _ => None,
    }
}

#[uniffi::export]
pub fn sh_br_ca_with_context(
    body: String,
    slug: String,
    name: String,
    seq: i64,
    active_nav: Option<String>,
    error: Option<String>,
) -> String {
    let mut parts = vec![format!(
        "Viewing Custom App \"{name}\" (/apps/{slug}, version v{seq})."
    )];
    if let Some(nav) = active_nav.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("Active nav view: {nav}."));
    }
    if let Some(err) = error.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("Latest runtime error in sandbox: {err}"));
    }
    let suffix = format!(
        "\n\n<!-- vesper:custom-app-context -->\n{}",
        parts.join("\n")
    );
    if body.ends_with(&suffix) {
        body
    } else {
        format!("{body}{suffix}")
    }
}

// MARK: - Host WebView Origin, Navigation & Ask-Dock Security Guards

const TRUSTED_EMBED_FRAME_HOSTS: &[&str] = &["youtube-nocookie.com", "youtube.com", "twitch.tv"];

fn sanitize_ask_dock_prompt_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(prefix_chars(trimmed, MAX_ASK_DOCK_PROMPT_CHARS))
}

#[uniffi::export]
pub fn sh_br_ca_sanitize_ask_dock_prompt(raw: String) -> Option<String> {
    sanitize_ask_dock_prompt_str(&raw)
}

#[uniffi::export]
pub fn sh_br_ca_evaluate_ask_dock(
    prompt: String,
    has_pending_confirmation: bool,
) -> ShBrAskDockDecision {
    if has_pending_confirmation {
        return ShBrAskDockDecision::Ignore;
    }
    match sanitize_ask_dock_prompt_str(&prompt) {
        Some(sanitized) => ShBrAskDockDecision::RequireUserConfirmation { prompt: sanitized },
        None => ShBrAskDockDecision::Ignore,
    }
}

#[uniffi::export]
pub fn sh_br_ca_parse_bridge_origin_url(url: String) -> Option<ShBrCustomAppBridgeOrigin> {
    bridge_origin_from_url(&url)
}

fn bridge_origin_from_url(url: &str) -> Option<ShBrCustomAppBridgeOrigin> {
    let parsed = parse_url(url)?;
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return None;
    }
    let host = parsed.host.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = match parsed.port {
        Some(p) if p > 0 => i64::from(p),
        _ => {
            if parsed.scheme == "https" {
                443
            } else {
                80
            }
        }
    };
    Some(ShBrCustomAppBridgeOrigin {
        scheme: parsed.scheme,
        host,
        port,
    })
}

#[uniffi::export]
pub fn sh_br_ca_parse_bridge_origin_parts(
    protocol: String,
    host: String,
    port: i64,
) -> Option<ShBrCustomAppBridgeOrigin> {
    let scheme = protocol.trim().to_ascii_lowercase();
    let h = host.trim().to_ascii_lowercase();
    if (scheme != "http" && scheme != "https") || h.is_empty() {
        return None;
    }
    let effective_port = if port > 0 {
        port
    } else if scheme == "https" {
        443
    } else {
        80
    };
    Some(ShBrCustomAppBridgeOrigin {
        scheme,
        host: h,
        port: effective_port,
    })
}

#[uniffi::export]
pub fn sh_br_ca_is_trusted_bridge_frame(
    is_main_frame: bool,
    origin_protocol: String,
    origin_host: String,
    origin_port: i64,
    frame_url: Option<String>,
    expected_app_url: Option<String>,
) -> bool {
    if !is_main_frame {
        return false;
    }
    let Some(expected_str) = expected_app_url.as_deref() else {
        return false;
    };
    let Some(expected_origin) = bridge_origin_from_url(expected_str) else {
        return false;
    };
    let Some(actual_origin) =
        sh_br_ca_parse_bridge_origin_parts(origin_protocol, origin_host, origin_port)
    else {
        return false;
    };
    if actual_origin != expected_origin {
        return false;
    }
    if let Some(furl) = frame_url.as_deref() {
        let Some(frame_origin) = bridge_origin_from_url(furl) else {
            return false;
        };
        if frame_origin != expected_origin {
            return false;
        }
    }
    true
}

fn normalized_path(path: &str) -> &str {
    if path.len() > 1 && path.ends_with('/') {
        &path[..path.len() - 1]
    } else {
        path
    }
}

fn urls_match_app_host(url: &str, expected: &str) -> bool {
    let Some(actual_origin) = bridge_origin_from_url(url) else {
        return false;
    };
    let Some(expected_origin) = bridge_origin_from_url(expected) else {
        return false;
    };
    if actual_origin != expected_origin {
        return false;
    }
    let Some(actual_parsed) = parse_url(url) else {
        return false;
    };
    let Some(expected_parsed) = parse_url(expected) else {
        return false;
    };
    normalized_path(&actual_parsed.path) == normalized_path(&expected_parsed.path)
}

fn is_trusted_video_embed_frame_url(url: &str) -> bool {
    let Some(parsed) = parse_url(url) else {
        return false;
    };
    if parsed.scheme != "https" || parsed.host.is_empty() {
        return false;
    }
    let host = parsed.host.to_ascii_lowercase();
    TRUSTED_EMBED_FRAME_HOSTS
        .iter()
        .any(|allowed| host == *allowed || host.ends_with(&format!(".{allowed}")))
}

#[uniffi::export]
pub fn sh_br_ca_navigation_decision(
    url: Option<String>,
    is_main_frame: bool,
    is_new_window: bool,
    is_link_activated: bool,
    expected_app_url: Option<String>,
) -> ShBrNavigationDecision {
    if is_new_window {
        if is_link_activated
            && let Some(safe) = parse_safe_url_str(url.as_deref(), &["https", "http"])
        {
            return ShBrNavigationDecision::OpenExternally { url: safe };
        }
        return ShBrNavigationDecision::Cancel;
    }

    if is_main_frame {
        if is_link_activated {
            if let Some(safe) = parse_safe_url_str(url.as_deref(), &["https", "http"]) {
                return ShBrNavigationDecision::OpenExternally { url: safe };
            }
            return ShBrNavigationDecision::Cancel;
        }
        let Some(u) = url.as_deref() else {
            return ShBrNavigationDecision::Cancel;
        };
        if u.eq_ignore_ascii_case("about:blank") {
            return ShBrNavigationDecision::Allow;
        }
        if let Some(expected) = expected_app_url.as_deref()
            && urls_match_app_host(u, expected)
        {
            return ShBrNavigationDecision::Allow;
        }
        return ShBrNavigationDecision::Cancel;
    }

    let Some(u) = url.as_deref() else {
        return ShBrNavigationDecision::Cancel;
    };
    if u.eq_ignore_ascii_case("about:srcdoc") || u.eq_ignore_ascii_case("about:blank") {
        return ShBrNavigationDecision::Allow;
    }
    if is_trusted_video_embed_frame_url(u) {
        return ShBrNavigationDecision::Allow;
    }
    ShBrNavigationDecision::Cancel
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_nix_mount_and_bytes() {
        assert_eq!(sh_br_ca_validate_slug("finance-tracker".into()), None);
        assert!(sh_br_ca_validate_slug("docs".into()).is_some());
        assert!(sh_br_ca_validate_slug("slides".into()).is_some());
        assert!(sh_br_ca_validate_slug("designs".into()).is_some());
        assert!(sh_br_ca_validate_slug("Bad_Slug".into()).is_some());
        assert!(sh_br_ca_is_valid_nix_package(
            "python3Packages.pandas".into()
        ));
        assert!(!sh_br_ca_is_valid_nix_package("python3..bad".into()));
        assert!(sh_br_ca_is_valid_mount_name("receipts_1".into()));
        assert!(!sh_br_ca_is_valid_mount_name("Bad".into()));
        assert!(sh_br_ca_is_valid_host_mount_path("~/Docs".into()));
        assert!(!sh_br_ca_is_valid_host_mount_path("relative/path".into()));
        assert_eq!(sh_br_ca_format_bytes(0), "0 B");
        assert_eq!(sh_br_ca_format_bytes(2048), "2 KB");
        assert_eq!(sh_br_ca_format_bytes(1536), "1.5 KB");
    }

    #[test]
    fn src_doc_and_host_html() {
        let html = sh_br_ca_build_src_doc(
            "budget".into(),
            3,
            "console.log('</script><img src=x>');".into(),
            Some("body { color: red; }</style>".into()),
            HashMap::from([
                ("--bg".into(), "#111".into()),
                ("--fg".into(), "#eee".into()),
            ]),
        );
        assert!(html.contains("default-src 'none'"));
        assert!(html.contains("window.__VESPER_APP__"));
        assert!(!html.contains("</script><img"));
        assert!(!html.contains("red; }</style>"));
        assert!(html.contains("--bg: #111;"));

        let host = sh_br_ca_build_host_html(
            "tv".into(),
            "TV \"Live\"".into(),
            html,
            HashMap::from([("--bg".into(), "#000".into())]),
            Some("tok-1234".into()),
        );
        assert!(host.contains("sandbox=\"allow-scripts\""));
        assert!(host.contains("x-webkit-airplay"));
        assert!(host.contains("webkitShowPlaybackTargetPicker"));
        assert!(host.contains("tok-1234"));
    }

    #[test]
    fn video_embed_resolution() {
        let yt = sh_br_ca_resolve_video_embed(
            "https://youtu.be/dQw4w9WgXcQ?t=1m30s".into(),
            "localhost".into(),
        )
        .unwrap();
        assert_eq!(yt.provider, ShBrVideoProvider::Youtube);
        assert_eq!(
            yt.embed_url,
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?autoplay=1&rel=0&start=90"
        );

        let yt_dup = sh_br_ca_resolve_video_embed(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&v=other123456&t=10&t=20".into(),
            "localhost".into(),
        )
        .unwrap();
        assert_eq!(
            yt_dup.embed_url,
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?autoplay=1&rel=0&start=10"
        );

        let tw = sh_br_ca_resolve_video_embed(
            "https://www.twitch.tv/videos/12345678".into(),
            "127.0.0.1".into(),
        )
        .unwrap();
        assert_eq!(tw.provider, ShBrVideoProvider::Twitch);
        assert!(tw.embed_url.contains("video=12345678&parent=127.0.0.1"));

        let uuid = "12345678-1234-4234-8234-123456789abc";
        assert_eq!(
            sh_br_ca_hls_relay_stream_id(Some(format!("vesper-hls:{uuid}"))),
            Some(uuid.into())
        );
        assert_eq!(
            sh_br_ca_local_media_embed(format!("vesper-media:{uuid}"), "media".into())
                .unwrap()
                .embed_url,
            format!("/api/v1/custom-apps/media/media/{uuid}/content")
        );
    }

    #[test]
    fn bridge_message_and_security_guards() {
        let msg = sh_br_ca_parse_bridge_message(
            r#"{"channel":"vesper:custom-app","id":"r1","type":"sql","payload":{"query":"SELECT 1","params":[1,"a"]},"bridgeToken":"tok"}"#.into(),
            Some("tok".into()),
        );
        assert_eq!(
            msg,
            Some(ShBrCustomAppBridgeMessage::Sql {
                id: "r1".into(),
                query: "SELECT 1".into(),
                params_json: r#"[1,"a"]"#.into(),
            })
        );
        assert_eq!(
            sh_br_ca_parse_bridge_message(
                r#"{"channel":"vesper:custom-app","id":"r1","type":"sql","payload":{"query":"SELECT 1"},"bridgeToken":"wrong"}"#.into(),
                Some("tok".into()),
            ),
            None
        );

        assert_eq!(
            sh_br_ca_evaluate_ask_dock("  Summarize  ".into(), false),
            ShBrAskDockDecision::RequireUserConfirmation {
                prompt: "Summarize".into()
            }
        );
        assert_eq!(
            sh_br_ca_evaluate_ask_dock("Summarize".into(), true),
            ShBrAskDockDecision::Ignore
        );

        let app_url = Some("http://127.0.0.1:8000/apps/budget".to_string());
        assert!(sh_br_ca_is_trusted_bridge_frame(
            true,
            "http".into(),
            "127.0.0.1".into(),
            8000,
            app_url.clone(),
            app_url.clone()
        ));
        assert!(!sh_br_ca_is_trusted_bridge_frame(
            false,
            "http".into(),
            "127.0.0.1".into(),
            8000,
            app_url.clone(),
            app_url.clone()
        ));
        assert_eq!(
            sh_br_ca_navigation_decision(
                Some("http://127.0.0.1:8000/apps/budget/".into()),
                true,
                false,
                false,
                app_url.clone()
            ),
            ShBrNavigationDecision::Allow
        );
        assert_eq!(
            sh_br_ca_navigation_decision(
                Some("https://evil.example/".into()),
                true,
                false,
                false,
                app_url.clone()
            ),
            ShBrNavigationDecision::Cancel
        );
        assert_eq!(
            sh_br_ca_navigation_decision(
                Some("https://example.com/docs".into()),
                true,
                false,
                true,
                app_url.clone()
            ),
            ShBrNavigationDecision::OpenExternally {
                url: "https://example.com/docs".into()
            }
        );
        assert_eq!(
            sh_br_ca_navigation_decision(
                Some("https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ".into()),
                false,
                false,
                false,
                app_url
            ),
            ShBrNavigationDecision::Allow
        );
    }
}
