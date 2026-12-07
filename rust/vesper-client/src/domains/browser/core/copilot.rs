//! Browser Co-Pilot gate descriptions, command status formatting, API path builders,
//! and self-contained Set-of-Mark DOM scripts (`BrowserCoPilotLogic.swift`).

use serde::{Deserialize, Serialize};

use super::url_util::percent_encode_path_segment;

pub const DEFAULT_MAX_ELEMENTS: i64 = 120;
pub const MAX_ELEMENTS_LIMIT: i64 = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateDescription {
    pub title: String,
    pub icon: String,
    pub tint: String,
}

pub fn gate_description(reason: &str, summary: &str) -> GateDescription {
    match reason.trim().to_lowercase().as_str() {
        "form_submit" => GateDescription {
            title: "Form Submit".to_string(),
            icon: "paperplane.fill".to_string(),
            tint: "orange".to_string(),
        },
        "external_navigation" => GateDescription {
            title: "External Domain".to_string(),
            icon: "arrow.up.right.square.fill".to_string(),
            tint: "orange".to_string(),
        },
        "file_upload" => GateDescription {
            title: "File Upload".to_string(),
            icon: "doc.badge.arrow.up.fill".to_string(),
            tint: "red".to_string(),
        },
        "destructive_action" => GateDescription {
            title: "High-Impact Action".to_string(),
            icon: "exclamationmark.triangle.fill".to_string(),
            tint: "red".to_string(),
        },
        "captcha" => GateDescription {
            title: "Human Verification".to_string(),
            icon: "hand.raised.fill".to_string(),
            tint: "orange".to_string(),
        },
        _ => GateDescription {
            title: if summary.is_empty() {
                "Approval Required".to_string()
            } else {
                "High-Impact Action".to_string()
            },
            icon: "shield.lefthalf.filled".to_string(),
            tint: "orange".to_string(),
        },
    }
}

pub fn action_status_text(kind: &str, mark_id: Option<i64>) -> String {
    match kind.to_lowercase().as_str() {
        "observe" => "Observing page…".to_string(),
        "click" => match mark_id {
            Some(id) => format!("Clicking [{id}]…"),
            None => "Clicking element…".to_string(),
        },
        "type" => match mark_id {
            Some(id) => format!("Typing in [{id}]…"),
            None => "Typing…".to_string(),
        },
        "select" => match mark_id {
            Some(id) => format!("Selecting option in [{id}]…"),
            None => "Selecting option…".to_string(),
        },
        "scroll" => "Scrolling page…".to_string(),
        "wait" => "Waiting for page…".to_string(),
        "navigate" => "Navigating…".to_string(),
        _ => "Working…".to_string(),
    }
}

pub fn clamp_explicit_max_elements(raw: Option<i64>) -> Option<i64> {
    let v = raw?;
    if v <= 0 {
        return None;
    }
    Some(v.clamp(1, MAX_ELEMENTS_LIMIT))
}

pub fn api_path(route: &str, id: Option<&str>) -> Result<String, String> {
    match route {
        "set_copilot" => {
            let escaped = percent_encode_path_segment(id.unwrap_or_default());
            Ok(format!("/api/v1/chats/{escaped}/browser-copilot"))
        }
        "pending" => Ok("/api/v1/browser-copilot/pending".to_string()),
        "submit_result" => {
            let escaped = percent_encode_path_segment(id.unwrap_or_default());
            Ok(format!("/api/v1/browser-copilot/commands/{escaped}/result"))
        }
        "decide" => {
            let escaped = percent_encode_path_segment(id.unwrap_or_default());
            Ok(format!(
                "/api/v1/browser-copilot/commands/{escaped}/decision"
            ))
        }
        "takeover" => Ok("/api/v1/browser-copilot/takeover".to_string()),
        other => Err(format!("unknown copilot api route: {other}")),
    }
}

pub fn observe_javascript(max_elements: i64) -> String {
    let clamped = max_elements.clamp(1, MAX_ELEMENTS_LIMIT);
    let body = r#"  const MAX_SCAN = Math.max(MAX_ELEMENTS * 5, 600);
  const MAX_TEXT = 100000;
  const OVERLAY_ID = '__vesper_som_overlay';
  const HIGHLIGHT_ID = '__vesper_som_highlight';
  const PRIMARY_SELECTOR = [
    'a[href]', 'button', 'input', 'select', 'textarea', 'summary',
    '[role="button"]', '[role="link"]', '[role="tab"]', '[role="menuitem"]',
    '[role="menuitemcheckbox"]', '[role="menuitemradio"]', '[role="option"]',
    '[role="checkbox"]', '[role="radio"]', '[role="switch"]', '[role="combobox"]',
    '[role="textbox"]', '[role="treeitem"]', '[role="slider"]', '[role="spinbutton"]',
    '[role="listbox"] > :not([role="presentation"]):not([role="separator"]):not([role="group"])',
    '[aria-expanded]',
    '[contenteditable="true"]', '[contenteditable=""]', '[contenteditable="plaintext-only"]',
    '.select2-choice', '.select2-selection', '.select2-search-choice-close',
    '.select2-result-selectable > .select2-result-label', '.select2-results__option'
  ].join(', ');
  const PRIMARY_ANCESTOR_SELECTOR = [
    'a[href]', 'button', 'input', 'select', 'textarea', 'summary',
    '[role="button"]', '[role="link"]', '[role="tab"]', '[role="menuitem"]',
    '[role="menuitemcheckbox"]', '[role="menuitemradio"]', '[role="option"]',
    '[role="checkbox"]', '[role="radio"]', '[role="switch"]', '[role="combobox"]',
    '[role="textbox"]', '[role="treeitem"]',
    '[contenteditable="true"]', '[contenteditable=""]', '[contenteditable="plaintext-only"]'
  ].join(', ');
  const MODAL_SELECTOR = 'dialog[open], [aria-modal="true"], [role="dialog"], [role="alertdialog"], .tox-dialog, .mce-window, .modal.show, .modal.in';
  const TOOLBAR_SELECTOR = '[role="toolbar"], .tox-toolbar, .tox-toolbar-overlord, .tox-menubar, .tox-editor-header, .mce-toolbar, .mce-menubar';
  const CHROME_SELECTOR = 'header, nav, footer, [role="navigation"], [role="banner"], [role="contentinfo"]';
  const SKIP_POINTER_TAGS = new Set([
    'script', 'style', 'noscript', 'template', 'meta', 'link', 'head', 'html', 'body',
    'br', 'hr', 'col', 'colgroup', 'source', 'track',
    'ul', 'ol', 'dl', 'nav', 'main', 'form', 'table', 'thead', 'tbody', 'tfoot', 'fieldset'
  ]);
  const SENSITIVE_RE = /\b(password|passcode|passphrase|pin|cvv|cvc|security[\s_-]*code|card[\s_-]*number|credit[\s_-]*card|debit[\s_-]*card|ssn|social[\s_-]*security|routing[\s_-]*number|account[\s_-]*number|one[\s_-]?time[\s_-]?(code|password)|otp|2fa|secret|api[\s_-]*key)\b/i;

  const vw = window.innerWidth || document.documentElement.clientWidth || 1280;
  const vh = window.innerHeight || document.documentElement.clientHeight || 800;

  const existingOverlay = document.getElementById(OVERLAY_ID);
  if (existingOverlay) existingOverlay.remove();
  const existingHighlight = document.getElementById(HIGHLIGHT_ID);
  if (existingHighlight) existingHighlight.remove();

  const clearMarks = (root) => {
    if (!root || !root.querySelectorAll) return;
    for (const el of root.querySelectorAll('[data-vesper-som-id]')) {
      el.removeAttribute('data-vesper-som-id');
    }
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) clearMarks(el.shadowRoot);
    }
    for (const frame of root.querySelectorAll('iframe')) {
      try {
        if (frame.contentDocument) clearMarks(frame.contentDocument);
      } catch (_) {}
    }
  };
  clearMarks(document);

  const clean = (s, limit = 160) => {
    if (!s) return '';
    const collapsed = String(s).replace(/\s+/g, ' ').trim();
    return collapsed.length > limit ? collapsed.slice(0, limit) : collapsed;
  };

  const docOf = (el) => (el && el.ownerDocument) || document;
  const winOf = (el) => docOf(el).defaultView || window;

  const isClipHidden = (style) => {
    if (!style) return false;
    const clip = style.clip || '';
    if (/^rect\(\s*0(?:px)?\s*,?\s*0(?:px)?\s*,?\s*0(?:px)?\s*,?\s*0(?:px)?\s*\)$/i.test(clip)) return true;
    const cp = style.clipPath || '';
    if (/^(?:inset\(\s*(?:50|100)%\s*\)|circle\(\s*0(?:px|%)?\b|polygon\(\s*0(?:px)?\s+0(?:px)?(?:\s*,\s*0(?:px)?\s+0(?:px)?)+\s*\))/i.test(cp)) return true;
    return false;
  };

  const isDisabled = (el) => {
    if (!el || el.nodeType !== 1) return true;
    if (el.disabled === true || el.hasAttribute('disabled') || el.getAttribute('aria-disabled') === 'true') return true;
    try {
      if (el.matches && el.matches(':disabled')) return true;
    } catch (_) {}
    if (el.closest && (el.closest('.select2-disabled') || el.closest('.select2-result-unselectable'))) return true;
    return false;
  };

  const isOffscreenHelper = (el) => {
    if (!el || !el.classList) return false;
    return el.classList.contains('select2-offscreen')
      || el.classList.contains('select2-hidden-accessible')
      || el.classList.contains('select2-focusser');
  };

  const topRectOf = (el, frameOffset) => {
    const rect = el.getBoundingClientRect();
    const ox = frameOffset ? frameOffset.x : 0;
    const oy = frameOffset ? frameOffset.y : 0;
    return {
      raw: rect,
      left: rect.left + ox,
      top: rect.top + oy,
      right: rect.right + ox,
      bottom: rect.bottom + oy,
      width: rect.width,
      height: rect.height
    };
  };

  const isVisible = (el, frameOffset) => {
    if (!el || el.nodeType !== 1) return false;
    if (el.id === OVERLAY_ID || el.id === HIGHLIGHT_ID) return false;
    if (el.closest && (el.closest('#' + OVERLAY_ID) || el.closest('#' + HIGHLIGHT_ID))) return false;
    if (isDisabled(el) || isOffscreenHelper(el)) return false;
    if (el.getAttribute('aria-hidden') === 'true' || el.hasAttribute('inert') || el.hasAttribute('hidden')) return false;
    const tag = (el.tagName || '').toLowerCase();
    if (tag === 'input' && (el.getAttribute('type') || '').toLowerCase() === 'hidden') return false;

    const win = winOf(el);
    const doc = docOf(el);
    const style = win.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') return false;
    if (parseFloat(style.opacity || '1') <= 0.01) return false;
    if (style.pointerEvents === 'none') return false;
    if (isClipHidden(style)) return false;
    if (typeof el.checkVisibility === 'function') {
      try {
        if (!el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return false;
      } catch (_) {}
    }

    const tr = topRectOf(el, frameOffset);
    if (!tr.raw || tr.width < 2 || tr.height < 2) return false;
    if (frameOffset && frameOffset.clipRect) {
      const c = frameOffset.clipRect;
      if (tr.bottom <= c.top + 1 || tr.top >= c.bottom - 1 || tr.right <= c.left + 1 || tr.left >= c.right - 1) return false;
    }
    if (tr.bottom <= 0 || tr.top >= vh || tr.right <= 0 || tr.left >= vw) return false;

    const rect = tr.raw;
    let stopOverflowClip = style.position === 'fixed';
    let pendingAbsolute = style.position === 'absolute';
    let cur = el.parentElement || (el.getRootNode && el.getRootNode().host) || null;
    let hops = 0;
    while (cur && cur.nodeType === 1 && hops < 40) {
      hops++;
      if (cur.getAttribute('aria-hidden') === 'true' || cur.hasAttribute('inert') || cur.hasAttribute('hidden')) return false;
      const cStyle = win.getComputedStyle(cur);
      if (!cStyle || cStyle.display === 'none' || cStyle.visibility === 'hidden' || cStyle.visibility === 'collapse') return false;
      if (parseFloat(cStyle.opacity || '1') <= 0.01) return false;
      if (isClipHidden(cStyle)) return false;

      if (!stopOverflowClip && cur !== doc.body && cur !== doc.documentElement) {
        const isCB = cStyle.position !== 'static'
          || (cStyle.transform && cStyle.transform !== 'none')
          || (cStyle.filter && cStyle.filter !== 'none')
          || (cStyle.perspective && cStyle.perspective !== 'none')
          || /paint|layout|strict|content/.test(cStyle.contain || '');
        const ox = cStyle.overflowX || cStyle.overflow || 'visible';
        const oy = cStyle.overflowY || cStyle.overflow || 'visible';
        const clipsY = oy === 'clip' || ((!pendingAbsolute || isCB) && (oy === 'hidden' || oy === 'scroll' || oy === 'auto'));
        const clipsX = ox === 'clip' || ((!pendingAbsolute || isCB) && (ox === 'hidden' || ox === 'scroll' || ox === 'auto'));
        if (clipsY || clipsX) {
          const ancRect = cur.getBoundingClientRect();
          if (clipsY && (ancRect.height < 2 || rect.bottom <= ancRect.top + 1 || rect.top >= ancRect.bottom - 1)) return false;
          if (clipsX && (ancRect.width < 2 || rect.right <= ancRect.left + 1 || rect.left >= ancRect.right - 1)) return false;
        }
        if (isCB) pendingAbsolute = false;
      }
      if (cStyle.position === 'fixed') {
        stopOverflowClip = true;
        pendingAbsolute = false;
      } else if (cStyle.position === 'absolute' && !stopOverflowClip) {
        pendingAbsolute = true;
      }
      cur = cur.parentElement || (cur.getRootNode && cur.getRootNode().host) || null;
    }
    return true;
  };

  const isContainerVisible = (el) => {
    if (!el || el.nodeType !== 1) return false;
    if (el.getAttribute('aria-hidden') === 'true' || el.hasAttribute('inert') || el.hasAttribute('hidden')) return false;
    const win = winOf(el);
    const style = win.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') return false;
    if (parseFloat(style.opacity || '1') <= 0.01) return false;
    if (typeof el.checkVisibility === 'function') {
      try {
        if (!el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return false;
      } catch (_) {}
    }
    const rect = el.getBoundingClientRect();
    if (!rect || rect.width < 16 || rect.height < 16) return false;
    if (rect.bottom <= 0 || rect.top >= vh || rect.right <= 0 || rect.left >= vw) return false;
    return true;
  };

  const resolveUnderlyingSelect = (el) => {
    if (!el || el.nodeType !== 1) return null;
    const tag = (el.tagName || '').toLowerCase();
    if (tag === 'select') return el;
    const doc = docOf(el);
    const s2 = el.closest ? el.closest('.select2-container, .select2') : null;
    if (!s2) return null;
    if (s2.id && s2.id.startsWith('s2id_')) {
      const origId = s2.id.slice(5);
      if (origId) {
        const byId = doc.getElementById(origId);
        if (byId && (byId.tagName || '').toLowerCase() === 'select') return byId;
      }
    }
    for (const sib of [s2.nextElementSibling, s2.previousElementSibling]) {
      if (sib && (sib.tagName || '').toLowerCase() === 'select') return sib;
    }
    if (s2.parentElement) {
      const sel = s2.parentElement.querySelector('select.select2-offscreen, select.select2-hidden-accessible, select[aria-hidden="true"]');
      if (sel) return sel;
    }
    return null;
  };

  const labelFor = (el) => {
    const doc = docOf(el);
    const root = (el.getRootNode && el.getRootNode()) || doc;
    const aria = el.getAttribute('aria-label');
    if (aria && aria.trim()) return clean(aria);
    const labelledBy = el.getAttribute('aria-labelledby');
    if (labelledBy) {
      const parts = labelledBy.split(/\s+/).map((id) => {
        const ref = (root.getElementById && root.getElementById(id)) || doc.getElementById(id);
        return ref ? clean(ref.innerText || ref.textContent || '') : '';
      }).filter(Boolean);
      if (parts.length) return clean(parts.join(' '));
    }
    if (el.labels && el.labels.length > 0) {
      for (const lbl of Array.from(el.labels)) {
        const t = clean(lbl.innerText || lbl.textContent || '');
        if (t) return t;
      }
    }
    if (el.id) {
      try {
        const sel = 'label[for="' + CSS.escape(el.id) + '"]';
        const lbl = (root.querySelector && root.querySelector(sel)) || doc.querySelector(sel);
        if (lbl) {
          const t = clean(lbl.innerText || lbl.textContent || '');
          if (t) return t;
        }
      } catch (_) {}
    }
    const parentLabel = el.closest ? el.closest('label') : null;
    if (parentLabel && parentLabel !== el) {
      const t = clean(parentLabel.innerText || parentLabel.textContent || '');
      if (t) return t;
    }
    const tag = (el.tagName || '').toLowerCase();
    const type = (el.getAttribute('type') || '').toLowerCase();
    if (tag === 'input' && (type === 'submit' || type === 'button' || type === 'reset')) {
      const btnCaption = clean(el.value || el.getAttribute('value') || el.getAttribute('title') || el.getAttribute('name') || '');
      if (btnCaption) return btnCaption;
    }
    if (tag === 'input' || tag === 'textarea' || tag === 'select') {
      return clean(el.getAttribute('placeholder') || el.getAttribute('title') || el.getAttribute('name') || '');
    }
    const ownText = clean(el.innerText || el.textContent || el.getAttribute('title') || el.getAttribute('alt') || '');
    if (el.classList && (el.classList.contains('select2-choice') || el.classList.contains('select2-selection'))) {
      const underlying = resolveUnderlyingSelect(el);
      if (underlying) {
        const fieldLabel = labelFor(underlying);
        if (fieldLabel) {
          if (!ownText || ownText.toLowerCase().includes(fieldLabel.toLowerCase())) return ownText || fieldLabel;
          return clean(fieldLabel + ' (' + ownText + ')');
        }
      }
    }
    return ownText;
  };

  const isSensitive = (el, label) => {
    const tag = (el.tagName || '').toLowerCase();
    const type = (el.getAttribute('type') || '').toLowerCase();
    if (type === 'password') return true;
    const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
    if (ac.includes('password') || ac.includes('cc-') || ac.includes('one-time-code')) return true;
    if (tag === 'input' || tag === 'textarea' || el.isContentEditable) {
      const probe = [
        label,
        el.getAttribute('placeholder') || '',
        el.getAttribute('name') || '',
        el.id || '',
        el.getAttribute('aria-label') || ''
      ].join(' ');
      if (SENSITIVE_RE.test(probe)) return true;
    }
    return false;
  };

  const gatedReasonFor = (el, proxiedControl) => {
    const checkControl = (node) => {
      if (!node || node.nodeType !== 1) return '';
      const tag = (node.tagName || '').toLowerCase();
      const type = (node.getAttribute('type') || '').toLowerCase();
      if (tag === 'input' && type === 'file') return 'file_upload';
      const inForm = Boolean(node.form || (node.closest && node.closest('form')));
      if (type === 'submit'
        || (tag === 'input' && type === 'image')
        || (tag === 'button' && inForm && type !== 'button' && type !== 'reset')) {
        return 'form_submit';
      }
      return '';
    };
    const direct = checkControl(el);
    if (direct) return direct;
    if (proxiedControl) {
      const fromProxy = checkControl(proxiedControl);
      if (fromProxy) return fromProxy;
    }
    if ((el.tagName || '').toLowerCase() === 'label' && el.control) {
      return checkControl(el.control);
    }
    return '';
  };

  const resolveHiddenInputLabel = (inputEl, root, frameOffset) => {
    const candidates = [];
    if (inputEl.labels && inputEl.labels.length > 0) {
      for (const lbl of Array.from(inputEl.labels)) candidates.push(lbl);
    }
    if (inputEl.id) {
      try {
        const sel = 'label[for="' + CSS.escape(inputEl.id) + '"]';
        if (root && root.querySelector) {
          const found = root.querySelector(sel);
          if (found) candidates.push(found);
        }
        const docFound = docOf(inputEl).querySelector(sel);
        if (docFound) candidates.push(docFound);
      } catch (_) {}
    }
    const wrapping = inputEl.closest ? inputEl.closest('label') : null;
    if (wrapping) candidates.push(wrapping);
    for (const lbl of candidates) {
      if (isVisible(lbl, frameOffset)) return lbl;
    }
    return null;
  };

  // Detect CAPTCHA / anti-bot / human-verification challenges.
  let captchaDetected = false;
  let captchaReason = '';
  const checkCaptchaRoot = (root) => {
    if (captchaDetected || !root || !root.querySelectorAll) return;
    for (const frame of root.querySelectorAll('iframe')) {
      const src = (frame.getAttribute('src') || '').toLowerCase();
      const title = (frame.getAttribute('title') || '').toLowerCase();
      if (/recaptcha|hcaptcha|challenges\.cloudflare\.com|cf-turnstile|turnstile|arkoselabs|funcaptcha|geetest|captcha/.test(src + ' ' + title)) {
        if (isVisible(frame) || src.includes('challenges.cloudflare.com')) {
          captchaDetected = true;
          captchaReason = 'Detected embedded CAPTCHA or human verification iframe.';
          return;
        }
      }
    }
    for (const el of root.querySelectorAll('.g-recaptcha, .h-captcha, .cf-turnstile, [data-sitekey], altcha-widget, #cf-turnstile, #turnstile-wrapper')) {
      if (isVisible(el)) {
        captchaDetected = true;
        captchaReason = 'Detected CAPTCHA or anti-bot verification widget.';
        return;
      }
    }
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) checkCaptchaRoot(el.shadowRoot);
    }
  };
  checkCaptchaRoot(document);
  if (!captchaDetected && document.body) {
    const bodySnippet = (document.body.innerText || '').slice(0, 4000).toLowerCase();
    if (/verify you are human|i'm not a robot|i am not a robot|checking if the site connection is secure|complete the security check to access/.test(bodySnippet)) {
      captchaDetected = true;
      captchaReason = 'Page displays a human verification / anti-bot challenge.';
    }
  }

  // Detect open detached dropdown overlays and the active top-most modal/dialog.
  const activeDropdowns = [];
  for (const el of document.querySelectorAll('#select2-drop, .select2-dropdown, .tox-menu, .mce-menu, .dropdown-menu.show')) {
    if (isContainerVisible(el)) activeDropdowns.push(el);
  }
  for (const el of document.querySelectorAll('[role="listbox"], [role="menu"]')) {
    if (!isContainerVisible(el)) continue;
    const pos = window.getComputedStyle(el).position;
    if (pos === 'fixed' || pos === 'absolute') activeDropdowns.push(el);
  }

  let topModal = null;
  let topModalZ = -Infinity;
  for (const el of document.querySelectorAll(MODAL_SELECTOR)) {
    if (!isContainerVisible(el)) continue;
    const zRaw = parseInt(window.getComputedStyle(el).zIndex, 10);
    const z = Number.isFinite(zRaw) ? zRaw : 0;
    if (!topModal || z >= topModalZ) {
      topModal = el;
      topModalZ = z;
    }
  }

  // Collect interactive elements across document, open Shadow DOM roots, and accessible same-origin iframes.
  const seen = new Set();
  const proxyControlMap = new WeakMap();
  const candidates = [];

  const hasSeenAncestor = (el) => {
    let cur = el.parentElement;
    while (cur) {
      if (seen.has(cur)) return true;
      cur = cur.parentElement;
    }
    return false;
  };

  const addCandidate = (el, frameOffset, frameEl, secondary) => {
    if (candidates.length >= MAX_SCAN || seen.has(el)) return;
    seen.add(el);
    candidates.push({ el, frameOffset, frameEl, secondary, order: candidates.length });
  };

  const walk = (root, frameOffset, frameEl) => {
    if (!root || !root.querySelectorAll || candidates.length >= MAX_SCAN) return;

    // Pass 1: semantic interactive elements + hidden checkbox/radio/file label resolution.
    for (const el of root.querySelectorAll(PRIMARY_SELECTOR)) {
      if (candidates.length >= MAX_SCAN) break;
      if (seen.has(el)) continue;
      const tag = (el.tagName || '').toLowerCase();
      const inputType = tag === 'input' ? (el.getAttribute('type') || '').toLowerCase() : '';
      if (isVisible(el, frameOffset)) {
        addCandidate(el, frameOffset, frameEl, false);
      } else if (tag === 'input' && (inputType === 'checkbox' || inputType === 'radio' || inputType === 'file') && !isDisabled(el)) {
        const visibleLabel = resolveHiddenInputLabel(el, root, frameOffset);
        if (visibleLabel && !seen.has(visibleLabel)) {
          proxyControlMap.set(visibleLabel, el);
          addCandidate(visibleLabel, frameOffset, frameEl, false);
        }
      }
    }

    // Pass 2: non-semantic clickable disclosure/accordion headers (cursor: pointer / onclick).
    if (candidates.length < MAX_SCAN) {
      const doc = (root.nodeType === 9 ? root : root.ownerDocument) || document;
      const win = doc.defaultView || window;
      for (const el of root.querySelectorAll('*')) {
        if (candidates.length >= MAX_SCAN) break;
        if (seen.has(el)) continue;
        const tag = (el.tagName || '').toLowerCase();
        if (SKIP_POINTER_TAGS.has(tag)) continue;
        if (el.id === OVERLAY_ID || el.id === HIGHLIGHT_ID) continue;
        if (hasSeenAncestor(el)) continue;
        if (el.closest && el.closest(PRIMARY_ANCESTOR_SELECTOR)) continue;

        const tr = topRectOf(el, frameOffset);
        if (!tr.raw || tr.width < 8 || tr.height < 8 || tr.height > 180) continue;
        if (tr.width * tr.height > vw * vh * 0.45) continue;
        if (tr.bottom <= 0 || tr.top >= vh || tr.right <= 0 || tr.left >= vw) continue;

        const hasExplicit = el.hasAttribute('onclick');
        const style = win.getComputedStyle(el);
        if (!style || (!hasExplicit && style.cursor !== 'pointer')) continue;

        if (tag === 'label' && el.control && (seen.has(el.control) || isDisabled(el.control))) continue;
        if (!hasExplicit && el.querySelector && el.querySelector(PRIMARY_ANCESTOR_SELECTOR)) continue;
        if (!isVisible(el, frameOffset)) continue;

        const lbl = labelFor(el);
        if (!lbl || lbl.length > 120) continue;
        addCandidate(el, frameOffset, frameEl, true);
      }
    }

    // Recurse into open Shadow DOM roots.
    if (candidates.length < MAX_SCAN) {
      for (const el of root.querySelectorAll('*')) {
        if (candidates.length >= MAX_SCAN) break;
        if (el.shadowRoot) walk(el.shadowRoot, frameOffset, frameEl);
      }
    }

    // Recurse into visible same-origin iframes (e.g. TinyMCE WYSIWYG body).
    if (candidates.length < MAX_SCAN && !frameEl) {
      for (const frame of root.querySelectorAll('iframe')) {
        if (candidates.length >= MAX_SCAN) break;
        if (!isContainerVisible(frame)) continue;
        try {
          const childDoc = frame.contentDocument;
          if (!childDoc || !childDoc.body) continue;
          const fRect = frame.getBoundingClientRect();
          walk(childDoc, { x: fRect.left, y: fRect.top, clipRect: fRect }, frame);
        } catch (_) {}
      }
    }
  };
  walk(document, null, null);

  // Rank candidates: active dropdowns/modals > main-content controls > disclosures > editor toolbars > page chrome.
  const priorityFor = (entry) => {
    const el = entry.el;
    const topEl = entry.frameEl || el;
    if (!entry.frameEl && activeDropdowns.some((d) => d.contains(el))) return 0;
    if (topModal && topModal.contains(topEl)) return 0;
    const inToolbar = Boolean(topEl.closest && topEl.closest(TOOLBAR_SELECTOR));
    if (inToolbar) return entry.secondary ? 4 : 3;
    const chromeEl = topEl.closest ? topEl.closest(CHROME_SELECTOR) : null;
    const inChrome = Boolean(chromeEl && !chromeEl.querySelector('main') && chromeEl.getBoundingClientRect().height < vh * 0.65);
    if (inChrome) return entry.secondary ? 6 : 5;
    return entry.secondary ? 2 : 1;
  };

  candidates.sort((a, b) => {
    const pa = priorityFor(a);
    const pb = priorityFor(b);
    return pa !== pb ? pa - pb : a.order - b.order;
  });
  const selected = candidates.slice(0, MAX_ELEMENTS);

  const overlay = document.createElement('div');
  overlay.id = OVERLAY_ID;
  overlay.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483646;overflow:hidden;';

  const elements = [];
  let nextId = 1;
  for (const entry of selected) {
    const el = entry.el;
    const proxied = proxyControlMap.get(el) || null;
    const id = nextId++;
    el.setAttribute('data-vesper-som-id', String(id));
    const tr = topRectOf(el, entry.frameOffset);
    const tag = (el.tagName || '').toLowerCase();
    const proxiedType = proxied ? clean(proxied.getAttribute('type') || '', 40).toLowerCase() : '';
    const type = proxiedType || clean(el.getAttribute('type') || '', 40);
    let role = clean(el.getAttribute('role') || '', 40);
    if (!role) {
      if (proxiedType === 'checkbox' || proxiedType === 'radio') role = proxiedType;
      else if (el.classList && (el.classList.contains('select2-choice') || el.classList.contains('select2-selection'))) role = 'combobox';
      else if (el.classList && (el.classList.contains('select2-result-label') || el.classList.contains('select2-results__option'))) role = 'option';
      else if (el.hasAttribute('aria-expanded') || entry.secondary) role = 'button';
    }
    let label = labelFor(el);
    if (!label && proxied) label = labelFor(proxied);
    const href = tag === 'a' ? clean(el.getAttribute('href') || '', 300) : '';
    const placeholder = clean(el.getAttribute('placeholder') || (proxied ? (proxied.getAttribute('placeholder') || '') : ''), 120);
    const sensitive = isSensitive(el, label) || (proxied ? isSensitive(proxied, label) : false);

    let checked = null;
    const checkTarget = proxied || el;
    const checkTag = (checkTarget.tagName || '').toLowerCase();
    const checkType = (checkTarget.getAttribute('type') || '').toLowerCase();
    if (checkTag === 'input' && (checkType === 'checkbox' || checkType === 'radio')) {
      checked = Boolean(checkTarget.checked);
    } else {
      const ariaChecked = el.getAttribute('aria-checked');
      if (ariaChecked === 'true' || ariaChecked === 'false') checked = ariaChecked === 'true';
    }

    let expanded = null;
    const ariaExpanded = el.getAttribute('aria-expanded');
    if (ariaExpanded === 'true' || ariaExpanded === 'false') {
      expanded = ariaExpanded === 'true';
    } else if (tag === 'summary' && el.parentElement && (el.parentElement.tagName || '').toLowerCase() === 'details') {
      expanded = Boolean(el.parentElement.open);
    }

    // Never read .value on sensitive/password inputs.
    let valuePresent = false;
    if (checked !== null) {
      valuePresent = checked;
    } else if (!sensitive && (tag === 'input' || tag === 'textarea' || tag === 'select')) {
      try {
        const rawVal = el.value;
        valuePresent = typeof rawVal === 'string' && rawVal.length > 0;
      } catch (_) {
        valuePresent = false;
      }
    }
    const inForm = Boolean(
      el.form
      || (el.closest && el.closest('form'))
      || (proxied && (proxied.form || (proxied.closest && proxied.closest('form'))))
      || (entry.frameEl && entry.frameEl.closest && entry.frameEl.closest('form'))
    );
    const gatedReason = gatedReasonFor(el, proxied);

    const item = {
      id,
      tag,
      role,
      label,
      type,
      href,
      placeholder,
      value_present: valuePresent,
      sensitive,
      gated_reason: gatedReason,
      in_form: inForm,
      rect: {
        x: Math.round(tr.left * 10) / 10,
        y: Math.round(tr.top * 10) / 10,
        width: Math.round(tr.width * 10) / 10,
        height: Math.round(tr.height * 10) / 10
      }
    };
    if (checked !== null) item.checked = checked;
    if (expanded !== null) item.expanded = expanded;
    elements.push(item);

    const badge = document.createElement('div');
    badge.textContent = String(id);
    const top = Math.max(2, Math.min(vh - 18, tr.top - 6));
    const left = Math.max(2, Math.min(vw - 26, tr.left - 6));
    const bg = sensitive ? '#dc2626' : (gatedReason ? '#d97706' : '#0f172a');
    badge.style.cssText = 'position:fixed;top:' + top + 'px;left:' + left + 'px;'
      + 'background:' + bg + ';color:#fff;font:700 10px/14px -apple-system,BlinkMacSystemFont,monospace;'
      + 'padding:0 4px;border-radius:4px;border:1px solid rgba(255,255,255,0.85);'
      + 'box-shadow:0 1px 4px rgba(0,0,0,0.35);pointer-events:none;white-space:nowrap;';
    overlay.appendChild(badge);
  }

  if (document.documentElement) {
    document.documentElement.appendChild(overlay);
  }

  // Extract readable page text without overlay badges or input values.
  let pageText = '';
  try {
    const raw = document.body ? (document.body.innerText || '') : '';
    pageText = raw.length > MAX_TEXT ? raw.slice(0, MAX_TEXT) : raw;
  } catch (_) {
    pageText = '';
  }

  return JSON.stringify({
    url: String(window.location.href || ''),
    title: String(document.title || ''),
    text: pageText,
    elements,
    captcha_detected: captchaDetected,
    captcha_reason: captchaReason
  });
})();"#;
    format!("(() => {{\n  const MAX_ELEMENTS = {clamped};\n{body}")
}

fn js_string_literal(raw: &str) -> String {
    serde_json::to_string(raw).unwrap_or_else(|_| "\"\"".to_string())
}

pub fn execute_action_javascript(
    kind: &str,
    mark_id: Option<i64>,
    text: Option<&str>,
    value: Option<&str>,
    submit: bool,
    delta_y: Option<i64>,
) -> String {
    let kind_js = js_string_literal(&kind.to_lowercase());
    let mark_js = mark_id.map_or_else(|| "null".to_string(), |m| m.to_string());
    let text_js = text.map_or_else(|| "null".to_string(), js_string_literal);
    let value_js = value.map_or_else(|| "null".to_string(), js_string_literal);
    let submit_js = if submit { "true" } else { "false" };
    let delta_y_js = delta_y.unwrap_or(600).to_string();

    let body = r#"  const HIGHLIGHT_ID = '__vesper_som_highlight';
  const SENSITIVE_RE = /\b(password|passcode|passphrase|pin|cvv|cvc|security[\s_-]*code|card[\s_-]*number|credit[\s_-]*card|debit[\s_-]*card|ssn|social[\s_-]*security|routing[\s_-]*number|account[\s_-]*number|one[\s_-]?time[\s_-]?(code|password)|otp|2fa|secret|api[\s_-]*key)\b/i;

  const reply = (ok, action_summary, error) => JSON.stringify({
    ok: Boolean(ok),
    action_summary: action_summary || '',
    error: error || ''
  });

  const clean = (s, limit = 80) => {
    if (!s) return '';
    const c = String(s).replace(/\s+/g, ' ').trim();
    return c.length > limit ? c.slice(0, limit) : c;
  };

  const docOf = (el) => (el && el.ownerDocument) || document;
  const winOf = (el) => docOf(el).defaultView || window;

  const findByMark = (root, id, frameEl) => {
    if (!root || !root.querySelector) return null;
    const direct = root.querySelector('[data-vesper-som-id="' + id + '"]');
    if (direct) return { el: direct, frameEl: frameEl || null };
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) {
        const found = findByMark(el.shadowRoot, id, frameEl);
        if (found) return found;
      }
    }
    if (!frameEl) {
      for (const frame of root.querySelectorAll('iframe')) {
        try {
          if (frame.contentDocument) {
            const found = findByMark(frame.contentDocument, id, frame);
            if (found) return found;
          }
        } catch (_) {}
      }
    }
    return null;
  };

  const frameOffsetOf = (frameEl) => {
    if (!frameEl || !frameEl.getBoundingClientRect) return { x: 0, y: 0 };
    const fr = frameEl.getBoundingClientRect();
    return { x: fr.left, y: fr.top };
  };

  const clearHighlight = () => {
    const old = document.getElementById(HIGHLIGHT_ID);
    if (old) old.remove();
  };

  const showHighlight = (el, frameOffset) => {
    clearHighlight();
    if (!el || !el.getBoundingClientRect) return;
    const rect = el.getBoundingClientRect();
    const ox = frameOffset ? frameOffset.x : 0;
    const oy = frameOffset ? frameOffset.y : 0;
    const ring = document.createElement('div');
    ring.id = HIGHLIGHT_ID;
    ring.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;'
      + 'top:' + Math.max(0, rect.top + oy - 3) + 'px;'
      + 'left:' + Math.max(0, rect.left + ox - 3) + 'px;'
      + 'width:' + (rect.width + 6) + 'px;'
      + 'height:' + (rect.height + 6) + 'px;'
      + 'border:2px solid #f97316;border-radius:6px;'
      + 'box-shadow:0 0 0 4px rgba(249,115,22,0.28);';
    if (document.documentElement) document.documentElement.appendChild(ring);
  };

  const labelOf = (el) => {
    const doc = docOf(el);
    const root = (el.getRootNode && el.getRootNode()) || doc;
    if (el.labels && el.labels.length > 0) {
      for (const lbl of Array.from(el.labels)) {
        const t = clean(lbl.innerText || lbl.textContent || '');
        if (t) return t;
      }
    }
    const labelledBy = el.getAttribute('aria-labelledby');
    if (labelledBy) {
      const parts = labelledBy.split(/\s+/).map((id) => {
        const ref = (root.getElementById && root.getElementById(id)) || doc.getElementById(id);
        return ref ? clean(ref.innerText || ref.textContent || '') : '';
      }).filter(Boolean);
      if (parts.length) return clean(parts.join(' '));
    }
    return clean(el.getAttribute('aria-label') || el.innerText || el.textContent || el.getAttribute('placeholder') || el.getAttribute('name') || el.tagName || '');
  };

  const isSensitiveTarget = (el) => {
    const type = (el.getAttribute('type') || '').toLowerCase();
    if (type === 'password') return true;
    const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
    if (ac.includes('password') || ac.includes('cc-') || ac.includes('one-time-code')) return true;
    const probe = [
      labelOf(el),
      el.getAttribute('aria-label') || '',
      el.getAttribute('placeholder') || '',
      el.getAttribute('name') || '',
      el.id || ''
    ].join(' ');
    return SENSITIVE_RE.test(probe);
  };

  const resolveUnderlyingSelect = (el) => {
    if (!el || el.nodeType !== 1) return null;
    const tag = (el.tagName || '').toLowerCase();
    if (tag === 'select') return el;
    const doc = docOf(el);
    const s2 = el.closest ? el.closest('.select2-container, .select2') : null;
    if (s2) {
      if (s2.id && s2.id.startsWith('s2id_')) {
        const origId = s2.id.slice(5);
        if (origId) {
          const byId = doc.getElementById(origId);
          if (byId && (byId.tagName || '').toLowerCase() === 'select') return byId;
        }
      }
      for (const sib of [s2.nextElementSibling, s2.previousElementSibling]) {
        if (sib && (sib.tagName || '').toLowerCase() === 'select') return sib;
      }
      if (s2.parentElement) {
        const sel = s2.parentElement.querySelector('select.select2-offscreen, select.select2-hidden-accessible, select[aria-hidden="true"]');
        if (sel) return sel;
      }
    }
    if (tag === 'label' && el.control && (el.control.tagName || '').toLowerCase() === 'select') {
      return el.control;
    }
    return null;
  };

  if (KIND === 'scroll') {
    const beforeY = window.scrollY;
    try {
      window.scrollBy({ top: DELTA_Y, behavior: 'instant' });
    } catch (_) {
      window.scrollBy(0, DELTA_Y);
    }
    if (Math.abs(window.scrollY - beforeY) < 1) {
      // Fall back to scrolling the active modal/dropdown or largest visible scrollable container.
      const canScroll = (node) => {
        if (!node || node.nodeType !== 1) return false;
        const st = window.getComputedStyle(node);
        if (!st || st.display === 'none' || st.visibility === 'hidden') return false;
        if (!/(auto|scroll)/.test(st.overflowY || st.overflow || '')) return false;
        if (node.scrollHeight <= node.clientHeight + 4) return false;
        if (DELTA_Y > 0 && node.scrollTop + node.clientHeight >= node.scrollHeight - 1) return false;
        if (DELTA_Y < 0 && node.scrollTop <= 1) return false;
        const r = node.getBoundingClientRect();
        return r.width >= 40 && r.height >= 40;
      };
      let scrollTarget = null;
      for (const prioritySel of ['#select2-drop .select2-results', 'dialog[open]', '[aria-modal="true"]', '[role="dialog"]', '.tox-dialog', '.mce-window']) {
        for (const root of document.querySelectorAll(prioritySel)) {
          if (canScroll(root)) { scrollTarget = root; break; }
          for (const child of root.querySelectorAll('*')) {
            if (canScroll(child)) { scrollTarget = child; break; }
          }
          if (scrollTarget) break;
        }
        if (scrollTarget) break;
      }
      if (!scrollTarget) {
        let bestArea = 0;
        for (const el of document.querySelectorAll('*')) {
          if (!canScroll(el)) continue;
          const r = el.getBoundingClientRect();
          const area = r.width * r.height;
          if (area > bestArea) { bestArea = area; scrollTarget = el; }
        }
      }
      if (scrollTarget) {
        scrollTarget.scrollTop += DELTA_Y;
      }
    }
    return reply(true, 'Scrolled ' + (DELTA_Y >= 0 ? 'down' : 'up') + ' ' + Math.abs(DELTA_Y) + 'px', '');
  }

  if (MARK_ID === null || MARK_ID === undefined) {
    return reply(false, '', 'Missing mark_id for ' + KIND);
  }

  const found = findByMark(document, MARK_ID, null);
  if (!found || !found.el) {
    return reply(false, '', 'Element [' + MARK_ID + '] not found on page. Call browser_observe to refresh markers.');
  }
  const target = found.el;
  const frameEl = found.frameEl;
  const win = winOf(target);

  // Only scroll when the target is outside the visible viewport (avoids shifting/dismissing popups).
  const vw = window.innerWidth || document.documentElement.clientWidth || 1280;
  const vh = window.innerHeight || document.documentElement.clientHeight || 800;
  const preFrameOffset = frameOffsetOf(frameEl);
  const preRect = target.getBoundingClientRect();
  const outOfView = (preRect.top + preFrameOffset.y < 8)
    || (preRect.bottom + preFrameOffset.y > vh - 8)
    || (preRect.left + preFrameOffset.x < 8)
    || (preRect.right + preFrameOffset.x > vw - 8);
  if (outOfView) {
    try {
      target.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    } catch (_) {
      try { target.scrollIntoView({ block: 'center', inline: 'center' }); } catch (_) {}
    }
  }
  showHighlight(target, frameOffsetOf(frameEl));

  const label = labelOf(target);

  if (KIND === 'click') {
    try {
      const rect = target.getBoundingClientRect();
      const cx = rect.left + rect.width / 2;
      const cy = rect.top + rect.height / 2;
      const pointerBase = {
        bubbles: true, cancelable: true, composed: true, view: win,
        clientX: cx, clientY: cy, button: 0, pointerId: 1, pointerType: 'mouse', isPrimary: true
      };
      const mouseBase = {
        bubbles: true, cancelable: true, composed: true, view: win,
        detail: 1, clientX: cx, clientY: cy, button: 0, which: 1
      };

      if (typeof win.PointerEvent === 'function') {
        target.dispatchEvent(new win.PointerEvent('pointerdown', Object.assign({}, pointerBase, { buttons: 1 })));
      }
      const mousedownEvent = new win.MouseEvent('mousedown', Object.assign({}, mouseBase, { buttons: 1 }));
      const mousedownAllowed = target.dispatchEvent(mousedownEvent);
      if (mousedownAllowed && typeof target.focus === 'function') {
        try { target.focus({ preventScroll: true }); } catch (_) { target.focus(); }
      }
      if (typeof win.PointerEvent === 'function') {
        target.dispatchEvent(new win.PointerEvent('pointerup', Object.assign({}, pointerBase, { buttons: 0 })));
      }
      target.dispatchEvent(new win.MouseEvent('mouseup', Object.assign({}, mouseBase, { buttons: 0 })));

      if (target.isConnected) {
        const afterRect = target.getBoundingClientRect();
        if (afterRect.width > 0 && afterRect.height > 0) {
          if (typeof target.click === 'function') {
            target.click();
          } else {
            target.dispatchEvent(new win.MouseEvent('click', Object.assign({}, mouseBase, { buttons: 0 })));
          }
        }
      }
      return reply(true, 'Clicked [' + MARK_ID + '] ' + label, '');
    } catch (err) {
      clearHighlight();
      return reply(false, '', 'Click failed: ' + String(err));
    }
  }

  if (KIND === 'type') {
    if (isSensitiveTarget(target)) {
      clearHighlight();
      return reply(false, '', 'Refused to type into sensitive or password field [' + MARK_ID + ']. Ask the person to enter it directly.');
    }
    const nextText = TEXT === null ? '' : String(TEXT);
    const tag = (target.tagName || '').toLowerCase();
    try {
      if (typeof target.focus === 'function') {
        try { target.focus({ preventScroll: true }); } catch (_) { target.focus(); }
      }
      if (tag === 'input') {
        const setter = Object.getOwnPropertyDescriptor(win.HTMLInputElement.prototype, 'value')?.set;
        if (setter) setter.call(target, nextText);
        else target.value = nextText;
      } else if (tag === 'textarea') {
        const setter = Object.getOwnPropertyDescriptor(win.HTMLTextAreaElement.prototype, 'value')?.set;
        if (setter) setter.call(target, nextText);
        else target.value = nextText;
      } else if (target.isContentEditable) {
        target.textContent = nextText;
      } else {
        clearHighlight();
        return reply(false, '', 'Element [' + MARK_ID + '] is not a text input.');
      }
      const lastChar = nextText.length > 0 ? nextText[nextText.length - 1] : '';
      target.dispatchEvent(new win.KeyboardEvent('keydown', { key: lastChar || 'Unidentified', bubbles: true, cancelable: true }));
      try {
        target.dispatchEvent(new win.InputEvent('input', { bubbles: true, inputType: 'insertText', data: nextText }));
      } catch (_) {
        target.dispatchEvent(new win.Event('input', { bubbles: true }));
      }
      target.dispatchEvent(new win.KeyboardEvent('keyup', { key: lastChar || 'Unidentified', bubbles: true }));
      target.dispatchEvent(new win.Event('change', { bubbles: true }));
      if (SUBMIT) {
        const kd = new win.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true });
        const enterAllowed = target.dispatchEvent(kd);
        target.dispatchEvent(new win.KeyboardEvent('keypress', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true }));
        target.dispatchEvent(new win.KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true }));
        if (enterAllowed && target.isConnected) {
          const form = target.form || (target.closest ? target.closest('form') : null);
          if (form) {
            if (typeof form.requestSubmit === 'function') form.requestSubmit();
            else form.submit();
          }
        }
      }
      return reply(true, 'Typed into [' + MARK_ID + '] ' + label + (SUBMIT ? ' and submitted' : ''), '');
    } catch (err) {
      clearHighlight();
      return reply(false, '', 'Type failed: ' + String(err));
    }
  }

  if (KIND === 'select') {
    const selectEl = resolveUnderlyingSelect(target);
    if (!selectEl) {
      clearHighlight();
      return reply(false, '', 'Element [' + MARK_ID + '] is not a <select> menu.');
    }
    const selectWin = winOf(selectEl);
    const want = VALUE === null ? '' : String(VALUE).trim();
    const wantClean = clean(want, 300).toLowerCase();
    const opts = Array.from(selectEl.options || []).filter((opt) => !opt.disabled);
    let matched = opts.find((opt) => opt.value === want)
      || opts.find((opt) => clean(opt.text || '', 300).toLowerCase() === wantClean)
      || opts.find((opt) => String(opt.value || '').trim().toLowerCase() === wantClean);
    if (!matched) {
      clearHighlight();
      return reply(false, '', 'Option "' + want + '" not found in [' + MARK_ID + '] ' + label);
    }
    try {
      if (typeof selectEl.focus === 'function' && selectEl === target) {
        try { selectEl.focus({ preventScroll: true }); } catch (_) { selectEl.focus(); }
      }
      const setter = Object.getOwnPropertyDescriptor(selectWin.HTMLSelectElement.prototype, 'value')?.set;
      if (setter) setter.call(selectEl, matched.value);
      else selectEl.value = matched.value;
      matched.selected = true;
      selectEl.dispatchEvent(new selectWin.Event('input', { bubbles: true }));
      selectEl.dispatchEvent(new selectWin.Event('change', { bubbles: true }));
      // Keep Select2 v3 UI synchronized without double-firing application change handlers.
      if (selectEl !== target && typeof selectWin.jQuery === 'function') {
        try {
          const $sel = selectWin.jQuery(selectEl);
          if ($sel && typeof $sel.data === 'function' && $sel.data('select2')) {
            $sel.trigger('change.select2');
          }
        } catch (_) {}
      }
      return reply(true, 'Selected "' + clean(matched.text || matched.value, 80) + '" in [' + MARK_ID + '] ' + label, '');
    } catch (err) {
      clearHighlight();
      return reply(false, '', 'Select failed: ' + String(err));
    }
  }

  clearHighlight();
  return reply(false, '', 'Unsupported Co-Pilot action: ' + KIND);
})();"#;
    format!(
        "(() => {{\n  const KIND = {kind_js};\n  const MARK_ID = {mark_js};\n  const TEXT = {text_js};\n  const VALUE = {value_js};\n  const SUBMIT = {submit_js};\n  const DELTA_Y = {delta_y_js};\n{body}"
    )
}

pub fn clear_overlay_javascript() -> &'static str {
    r#"(() => {
  const overlay = document.getElementById('__vesper_som_overlay');
  if (overlay) overlay.remove();
  const highlight = document.getElementById('__vesper_som_highlight');
  if (highlight) highlight.remove();
  const clearMarks = (root) => {
    if (!root || !root.querySelectorAll) return;
    for (const el of root.querySelectorAll('[data-vesper-som-id]')) {
      el.removeAttribute('data-vesper-som-id');
    }
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) clearMarks(el.shadowRoot);
    }
    for (const frame of root.querySelectorAll('iframe')) {
      try {
        if (frame.contentDocument) clearMarks(frame.contentDocument);
      } catch (_) {}
    }
  };
  clearMarks(document);
  return true;
})();"#
}

// MARK: - Typed UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrGateDescription {
    pub title: String,
    pub icon: String,
    pub tint: String,
}

impl From<GateDescription> for BrGateDescription {
    fn from(v: GateDescription) -> Self {
        Self {
            title: v.title,
            icon: v.icon,
            tint: v.tint,
        }
    }
}

#[uniffi::export]
pub fn br_copilot_gate_description(reason: String, summary: String) -> BrGateDescription {
    gate_description(&reason, &summary).into()
}

#[uniffi::export]
pub fn br_copilot_action_status_text(kind: String, mark_id: Option<i64>) -> String {
    action_status_text(&kind, mark_id)
}

#[uniffi::export]
pub fn br_copilot_clamp_explicit_max_elements(raw: Option<i64>) -> Option<i64> {
    clamp_explicit_max_elements(raw)
}

#[uniffi::export]
pub fn br_copilot_api_path(route: String, id: Option<String>) -> String {
    api_path(&route, id.as_deref()).unwrap_or_default()
}

#[uniffi::export]
pub fn br_copilot_observe_javascript(max_elements: i64) -> String {
    observe_javascript(max_elements)
}

#[uniffi::export]
pub fn br_copilot_execute_action_javascript(
    kind: String,
    mark_id: Option<i64>,
    text: Option<String>,
    value: Option<String>,
    submit: bool,
    delta_y: Option<i64>,
) -> String {
    execute_action_javascript(
        &kind,
        mark_id,
        text.as_deref(),
        value.as_deref(),
        submit,
        delta_y,
    )
}

#[uniffi::export]
pub fn br_copilot_clear_overlay_javascript() -> String {
    clear_overlay_javascript().to_string()
}

#[derive(Deserialize)]
struct GateDescReq {
    reason: String,
    summary: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionStatusReq {
    kind: String,
    mark_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClampMaxReq {
    raw: Option<i64>,
}

#[derive(Deserialize)]
struct ApiPathReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ObserveJsReq {
    #[serde(default = "default_max_elements")]
    max_elements: i64,
}

fn default_max_elements() -> i64 {
    DEFAULT_MAX_ELEMENTS
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecuteJsReq {
    kind: String,
    mark_id: Option<i64>,
    text: Option<String>,
    value: Option<String>,
    #[serde(default)]
    submit: bool,
    delta_y: Option<i64>,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct OptIntResp {
    value: Option<i64>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "copilot.gate_description" => {
            let req: GateDescReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&gate_description(&req.reason, &req.summary))
                .map_err(|e| e.to_string())
        }
        "copilot.action_status_text" => {
            let req: ActionStatusReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: action_status_text(&req.kind, req.mark_id),
            })
            .map_err(|e| e.to_string())
        }
        "copilot.clamp_explicit_max_elements" => {
            let req: ClampMaxReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptIntResp {
                value: clamp_explicit_max_elements(req.raw),
            })
            .map_err(|e| e.to_string())
        }
        "copilot.api_path" => {
            let req: ApiPathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: api_path(&req.route, req.id.as_deref())?,
            })
            .map_err(|e| e.to_string())
        }
        "copilot.observe_javascript" => {
            let req: ObserveJsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: observe_javascript(req.max_elements),
            })
            .map_err(|e| e.to_string())
        }
        "copilot.execute_action_javascript" => {
            let req: ExecuteJsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: execute_action_javascript(
                    &req.kind,
                    req.mark_id,
                    req.text.as_deref(),
                    req.value.as_deref(),
                    req.submit,
                    req.delta_y,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "copilot.clear_overlay_javascript" => serde_json::to_string(&StringResp {
            value: clear_overlay_javascript().to_string(),
        })
        .map_err(|e| e.to_string()),
        _ => Err(format!("unknown copilot op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_descriptions_and_scripts() {
        let g = gate_description("file_upload", "Upload");
        assert_eq!(g.title, "File Upload");
        assert_eq!(g.tint, "red");

        let obs = observe_javascript(50);
        assert!(obs.contains("MAX_ELEMENTS = 50"));
        assert!(obs.contains("data-vesper-som-id"));
        assert!(obs.contains("if (!sensitive &&"));
        assert!(obs.contains("challenges\\.cloudflare\\.com"));

        let act = execute_action_javascript(
            "type",
            Some(12),
            Some("Hello \"world\"\nline2"),
            None,
            true,
            None,
        );
        assert!(act.contains("Hello \\\"world\\\"\\nline2"));
        assert!(act.contains("Refused to type into sensitive or password field"));

        let clear = clear_overlay_javascript();
        assert!(clear.contains("__vesper_som_overlay"));
    }
}
