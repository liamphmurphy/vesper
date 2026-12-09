//! Preview iframe probe injection and script rendering, ported from
//! `server/internal/playground/probe.go`.

use std::sync::LazyLock;

use regex::Regex;

use super::spec::RESERVED_PREFIX;

/// Bounds a page the gateway buffers to put the probe in; a larger one is
/// passed through without it.
pub const MAX_PROBED_PAGE: usize = 8 << 20;

/// The `<script>` tag injected into framed HTML pages.
pub const PROBE_TAG: &str = r#"<script src="/__vesper/probe.js"></script>"#;

static HEAD_TAG_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)<head(\s[^>]*)?>").ok());

/// Injects [`PROBE_TAG`] into an HTML payload (just after `<head ...>` if
/// present, otherwise prepended) when the payload is at most
/// [`MAX_PROBED_PAGE`] bytes.
pub fn inject_probe_bytes(body: &[u8]) -> Vec<u8> {
    if body.len() > MAX_PROBED_PAGE {
        return body.to_vec();
    }
    let tag = PROBE_TAG.as_bytes();
    if let Ok(text) = std::str::from_utf8(body)
        && let Some(re) = HEAD_TAG_RE.as_ref()
        && let Some(m) = re.find(text)
    {
        let idx = m.end();
        let mut out = Vec::with_capacity(body.len() + tag.len());
        out.extend_from_slice(&body[..idx]);
        out.extend_from_slice(tag);
        out.extend_from_slice(&body[idx..]);
        return out;
    }
    let mut out = Vec::with_capacity(body.len() + tag.len());
    out.extend_from_slice(tag);
    out.extend_from_slice(body);
    out
}

/// Renders the `/__vesper/probe.js` JavaScript payload configured with
/// `origins` (Vesper's allowed parent origins).
pub fn render_probe_script(origins: &[String]) -> String {
    let origins_json = serde_json::to_string(origins).unwrap_or_else(|_| "[]".to_owned());
    let _ = RESERVED_PREFIX;
    PROBE_SCRIPT_TEMPLATE.replace("__ORIGINS__", &origins_json)
}

const PROBE_SCRIPT_TEMPLATE: &str = r#"(() => {
  if (window.top === window || window.__vesperProbe) return;
  window.__vesperProbe = true;
  const origins = __ORIGINS__;
  const send = (m) => { for (const o of origins) { try { parent.postMessage(Object.assign({ vesperProbe: 1 }, m), o); } catch (_) {} } };
  const clip = (s) => { s = String(s); return s.length > 2000 ? s.slice(0, 2000) + "…" : s; };
  const fmt = (v) => {
    if (v instanceof Error) return clip(v.stack ? v.stack.split("\n").slice(0, 3).join("\n") : v.message);
    if (typeof v === "string") return clip(v);
    try { return clip(JSON.stringify(v)); } catch (_) { return clip(v); }
  };
  const where = () => send({ type: "location", path: location.pathname + location.search + location.hash, title: document.title });
  for (const m of ["pushState", "replaceState"]) {
    const orig = history[m];
    history[m] = function () { const r = orig.apply(this, arguments); where(); return r; };
  }
  addEventListener("popstate", where);
  addEventListener("hashchange", where);
  if (document.readyState === "loading") addEventListener("DOMContentLoaded", where); else where();
  const err = console.error;
  console.error = function () { send({ type: "console", text: Array.from(arguments).map(fmt).join(" ") }); return err.apply(this, arguments); };
  addEventListener("error", (e) => { if (e.message) send({ type: "console", text: clip(e.message + (e.filename ? " (" + e.filename + ":" + e.lineno + ")" : "")) }); });
  addEventListener("unhandledrejection", (e) => send({ type: "console", text: "Unhandled rejection: " + fmt(e.reason) }));
  const failed = (method, url, status, id, error) => send({ type: "request", method: String(method || "GET").toUpperCase(), url: clip(url), status, id: id || "", error: error || "" });
  const f = window.fetch;
  if (f) window.fetch = async function (input, init) {
    const method = (init && init.method) || (input && input.method) || "GET";
    const url = (input && input.url) || String(input);
    try {
      const r = await f.apply(this, arguments);
      if (r.status >= 400) failed(method, url, r.status, r.headers.get("X-Request-Id"));
      return r;
    } catch (e) { failed(method, url, 0, "", fmt(e)); throw e; }
  };
  const open = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url) {
    this.addEventListener("loadend", () => { if (this.status === 0 || this.status >= 400) failed(method, url, this.status, this.getResponseHeader("X-Request-Id"), this.status === 0 ? "network error" : ""); });
    return open.apply(this, arguments);
  };
  addEventListener("message", (e) => {
    if (!origins.includes(e.origin) || !e.data || !e.data.vesperProbe) return;
    if (e.data.type === "back") history.back();
    if (e.data.type === "forward") history.forward();
  });
})();
"#;
