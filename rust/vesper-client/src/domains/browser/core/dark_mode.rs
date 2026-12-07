//! Auto Dark Mode resolution logic & isolated WebKit script generation
//! (`BrowserDarkMode.swift` & `BrowserDarkModeScripts.swift`).

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use super::url_util::{normalize_host, parse_url};

pub const MIN_BRIGHTNESS: f64 = 0.85;
pub const MAX_BRIGHTNESS: f64 = 1.15;
pub const MIN_CONTRAST: f64 = 0.85;
pub const MAX_CONTRAST: f64 = 1.25;
pub const HANDLER_NAME: &str = "vesperDarkMode";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DarkModeMode {
    Auto,
    Always,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DarkModeTheme {
    Default,
    Midnight,
    Slate,
    Sepia,
}

impl DarkModeTheme {
    pub fn background_hex(self) -> &'static str {
        match self {
            Self::Default => "#181a1b",
            Self::Midnight => "#0b0d10",
            Self::Slate => "#191e26",
            Self::Sepia => "#1d1a16",
        }
    }

    pub fn base_brightness(self) -> f64 {
        match self {
            Self::Default => 0.94,
            Self::Midnight => 0.88,
            Self::Slate => 0.92,
            Self::Sepia => 0.92,
        }
    }

    pub fn base_contrast(self) -> f64 {
        match self {
            Self::Default => 0.95,
            Self::Midnight => 1.06,
            Self::Slate => 0.96,
            Self::Sepia => 0.94,
        }
    }

    pub fn sepia_amount(self) -> f64 {
        match self {
            Self::Default | Self::Midnight | Self::Slate => 0.0,
            Self::Sepia => 0.18,
        }
    }

    pub fn hue_offset_degrees(self) -> f64 {
        match self {
            Self::Default | Self::Midnight => 0.0,
            Self::Slate => 8.0,
            Self::Sepia => -4.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DarkModeSiteOverride {
    Inherit,
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DarkModePageStatus {
    #[serde(rename = "inactive")]
    Inactive,
    #[serde(rename = "applied")]
    Applied,
    #[serde(rename = "skipped_native")]
    SkippedNative,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DarkModeConfig {
    #[serde(default = "default_mode")]
    pub mode: DarkModeMode,
    #[serde(default = "default_theme")]
    pub theme: DarkModeTheme,
    #[serde(default = "default_true", rename = "respect_native_dark_mode")]
    pub respect_native_dark_mode: bool,
    #[serde(default = "default_true", rename = "dim_images")]
    pub dim_images: bool,
    #[serde(default = "default_one")]
    pub brightness: f64,
    #[serde(default = "default_one")]
    pub contrast: f64,
}

fn default_mode() -> DarkModeMode {
    DarkModeMode::Auto
}

fn default_theme() -> DarkModeTheme {
    DarkModeTheme::Default
}

fn default_true() -> bool {
    true
}

fn default_one() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DarkModeEffectiveState {
    pub enabled: bool,
    pub force_override: bool,
    pub theme: DarkModeTheme,
    pub respect_native_dark_mode: bool,
    pub dim_images: bool,
    pub brightness: f64,
    pub contrast: f64,
}

impl DarkModeEffectiveState {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            force_override: false,
            theme: DarkModeTheme::Default,
            respect_native_dark_mode: true,
            dim_images: true,
            brightness: 1.0,
            contrast: 1.0,
        }
    }
}

pub fn clamp_brightness(value: f64) -> f64 {
    if !value.is_finite() {
        return 1.0;
    }
    let clamped = value.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
    (clamped * 100.0).round() / 100.0
}

pub fn clamp_contrast(value: f64) -> f64 {
    if !value.is_finite() {
        return 1.0;
    }
    let clamped = value.clamp(MIN_CONTRAST, MAX_CONTRAST);
    (clamped * 100.0).round() / 100.0
}

pub fn has_custom_adjustments(brightness: f64, contrast: f64) -> bool {
    (brightness - 1.0).abs() >= 0.01 || (contrast - 1.0).abs() >= 0.01
}

pub fn site_override(
    url_string: &str,
    overrides: &BTreeMap<String, DarkModeSiteOverride>,
) -> DarkModeSiteOverride {
    let Some(host) = normalize_host(url_string) else {
        return DarkModeSiteOverride::Inherit;
    };
    overrides
        .get(&host)
        .copied()
        .unwrap_or(DarkModeSiteOverride::Inherit)
}

pub fn is_globally_active(config: &DarkModeConfig, system_is_dark: bool) -> bool {
    match config.mode {
        DarkModeMode::Auto => system_is_dark,
        DarkModeMode::Always => true,
        DarkModeMode::Off => false,
    }
}

pub fn effective_state(
    url_string: &str,
    config: &DarkModeConfig,
    system_is_dark: bool,
    site_overrides: &BTreeMap<String, DarkModeSiteOverride>,
) -> DarkModeEffectiveState {
    if !url_string.is_empty()
        && let Some(parsed) = parse_url(url_string)
        && !parsed.is_web_url()
    {
        return DarkModeEffectiveState::disabled();
    }

    let ov = site_override(url_string, site_overrides);
    let (enabled, force_override) = match ov {
        DarkModeSiteOverride::On => (true, true),
        DarkModeSiteOverride::Off => (false, false),
        DarkModeSiteOverride::Inherit => (is_globally_active(config, system_is_dark), false),
    };

    DarkModeEffectiveState {
        enabled,
        force_override,
        theme: config.theme,
        respect_native_dark_mode: config.respect_native_dark_mode,
        dim_images: config.dim_images,
        brightness: clamp_brightness(config.brightness),
        contrast: clamp_contrast(config.contrast),
    }
}

pub fn updating_site_override(
    override_val: DarkModeSiteOverride,
    raw_host: &str,
    overrides: &BTreeMap<String, DarkModeSiteOverride>,
) -> BTreeMap<String, DarkModeSiteOverride> {
    let Some(host) = normalize_host(raw_host) else {
        return overrides.clone();
    };
    let mut next = overrides.clone();
    if override_val == DarkModeSiteOverride::Inherit {
        next.remove(&host);
    } else {
        next.insert(host, override_val);
    }
    next
}

pub fn toggled_site_override(
    url_string: &str,
    config: &DarkModeConfig,
    system_is_dark: bool,
    site_overrides: &BTreeMap<String, DarkModeSiteOverride>,
    current_status: DarkModePageStatus,
) -> DarkModeSiteOverride {
    let current = site_override(url_string, site_overrides);
    let global_active = is_globally_active(config, system_is_dark);

    match current {
        DarkModeSiteOverride::On => {
            if global_active {
                DarkModeSiteOverride::Off
            } else {
                DarkModeSiteOverride::Inherit
            }
        }
        DarkModeSiteOverride::Off => {
            if global_active {
                DarkModeSiteOverride::Inherit
            } else {
                DarkModeSiteOverride::On
            }
        }
        DarkModeSiteOverride::Inherit => match current_status {
            DarkModePageStatus::Applied => DarkModeSiteOverride::Off,
            DarkModePageStatus::SkippedNative => DarkModeSiteOverride::On,
            DarkModePageStatus::Inactive => {
                if global_active {
                    DarkModeSiteOverride::Off
                } else {
                    DarkModeSiteOverride::On
                }
            }
        },
    }
}

/// Fields ordered alphabetically to match Swift's `.sortedKeys` JSON output.
#[derive(Serialize)]
struct ScriptPayload {
    #[serde(rename = "backgroundHex")]
    background_hex: String,
    #[serde(rename = "dimImages")]
    dim_images: bool,
    enabled: bool,
    #[serde(rename = "forceOverride")]
    force_override: bool,
    #[serde(rename = "mediaFilter")]
    media_filter: String,
    #[serde(rename = "mediaHoverFilter")]
    media_hover_filter: String,
    #[serde(rename = "respectNativeDarkMode")]
    respect_native_dark_mode: bool,
    #[serde(rename = "rootFilter")]
    root_filter: String,
}

fn encode_payload_json(state: &DarkModeEffectiveState) -> String {
    let brightness = clamp_brightness(state.brightness);
    let contrast = clamp_contrast(state.contrast);
    let eff_brightness = (state.theme.base_brightness() * brightness * 1000.0).round() / 1000.0;
    let eff_contrast = (state.theme.base_contrast() * contrast * 1000.0).round() / 1000.0;
    let hue_deg = 180.0 + state.theme.hue_offset_degrees();
    let mut root_parts = vec![
        "invert(1)".to_string(),
        format!("hue-rotate({hue_deg:.0}deg)"),
        format!("brightness({eff_brightness:.3})"),
        format!("contrast({eff_contrast:.3})"),
    ];
    if state.theme.sepia_amount() > 0.0 {
        root_parts.push(format!("sepia({:.2})", state.theme.sepia_amount()));
    }
    let media_invert_deg = 180.0 - state.theme.hue_offset_degrees();
    let base_media = format!("invert(1) hue-rotate({media_invert_deg:.0}deg)");
    let media_filter = if state.dim_images {
        format!("{base_media} brightness(0.88)")
    } else {
        base_media.clone()
    };

    let payload = ScriptPayload {
        background_hex: state.theme.background_hex().to_string(),
        dim_images: state.dim_images,
        enabled: state.enabled,
        force_override: state.force_override,
        media_filter,
        media_hover_filter: base_media,
        respect_native_dark_mode: state.respect_native_dark_mode,
        root_filter: root_parts.join(" "),
    };
    let raw = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
    raw.replace("</", "<\\/")
}

pub fn make_user_script_source(state: &DarkModeEffectiveState) -> String {
    let payload_json = encode_payload_json(state);
    format!(
        r#"(function() {{
  'use strict';
  var STYLE_ID = '__vesper_dark_mode_style__';
  var ATTR_ACTIVE = 'data-vesper-dark';
  var ATTR_BGIMG = 'data-vesper-dark-bgimg';
  var HANDLER = '{HANDLER_NAME}';
  var currentCfg = {payload_json};
  var lastReportedStatus = null;
  var bgScanScheduled = false;
  var nativeCheckScheduled = false;
  var observerInstalled = false;

  function postStatus(status) {{
    if (status === lastReportedStatus) return;
    lastReportedStatus = status;
    try {{
      if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers[HANDLER]) {{
        window.webkit.messageHandlers[HANDLER].postMessage({{ status: status }});
      }}
    }} catch (e) {{}}
  }}

  function parseRGB(str) {{
    if (!str || str === 'transparent') return null;
    var m = str.match(/rgba?\(\s*(\d+(?:\.\d+)?)\s*,\s*(\d+(?:\.\d+)?)\s*,\s*(\d+(?:\.\d+)?)(?:\s*,\s*(\d+(?:\.\d+)?))?\s*\)/i);
    if (!m) return null;
    var a = m[4] !== undefined ? parseFloat(m[4]) : 1;
    if (a < 0.08) return null;
    return {{ r: parseFloat(m[1]), g: parseFloat(m[2]), b: parseFloat(m[3]), a: a }};
  }}

  function relativeLuminance(rgb) {{
    function chan(v) {{
      var s = v / 255;
      return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
    }}
    return 0.2126 * chan(rgb.r) + 0.7152 * chan(rgb.g) + 0.0722 * chan(rgb.b);
  }}

  function detectNativeDarkMode() {{
    var root = document.documentElement;
    if (!root) return false;

    // Temporarily clear our attribute synchronously within the same frame to sample
    // the page's authentic background color without visible flicker.
    var wasActive = root.getAttribute(ATTR_ACTIVE) === '1';
    if (wasActive) root.removeAttribute(ATTR_ACTIVE);
    var isNativeDark = false;
    try {{
      var rootStyle = window.getComputedStyle(root);
      var bodyStyle = document.body ? window.getComputedStyle(document.body) : null;
      var bodyRGB = bodyStyle ? parseRGB(bodyStyle.backgroundColor) : null;
      var rootRGB = parseRGB(rootStyle.backgroundColor);
      var paintedRGB = bodyRGB || rootRGB;

      if (paintedRGB) {{
        if (relativeLuminance(paintedRGB) < 0.28) {{
          isNativeDark = true;
        }}
      }} else {{
        // Transparent canvas: check if the site declares dark color-scheme while WebKit is dark.
        var cs = ((bodyStyle && bodyStyle.colorScheme) || rootStyle.colorScheme || '').toLowerCase();
        var meta = document.querySelector('meta[name="color-scheme"]');
        var metaContent = meta ? (meta.getAttribute('content') || '').toLowerCase() : '';
        var prefersDark = window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches;
        if (prefersDark && ((cs.indexOf('dark') !== -1 && cs.indexOf('only light') === -1) || (metaContent.indexOf('dark') !== -1 && metaContent.indexOf('only light') === -1))) {{
          isNativeDark = true;
        }}
      }}

      // Also check primary text luminance when background is near-transparent on dark apps.
      if (!isNativeDark && bodyStyle && !paintedRGB) {{
        var textRGB = parseRGB(bodyStyle.color);
        if (textRGB && relativeLuminance(textRGB) > 0.65) {{
          isNativeDark = true;
        }}
      }}
    }} catch (e) {{
      isNativeDark = false;
    }}
    if (wasActive && !isNativeDark) {{
      root.setAttribute(ATTR_ACTIVE, '1');
    }}
    return isNativeDark;
  }}

  function buildCSS(cfg) {{
    return [
      'html[' + ATTR_ACTIVE + '="1"] {{',
      '  background-color: ' + cfg.backgroundHex + ' !important;',
      '  color-scheme: dark !important;',
      '  filter: ' + cfg.rootFilter + ' !important;',
      '}}',
      'html[' + ATTR_ACTIVE + '="1"] img,',
      'html[' + ATTR_ACTIVE + '="1"] video,',
      'html[' + ATTR_ACTIVE + '="1"] canvas,',
      'html[' + ATTR_ACTIVE + '="1"] iframe,',
      'html[' + ATTR_ACTIVE + '="1"] embed,',
      'html[' + ATTR_ACTIVE + '="1"] object,',
      'html[' + ATTR_ACTIVE + '="1"] svg image,',
      'html[' + ATTR_ACTIVE + '="1"] [' + ATTR_BGIMG + '="1"] {{',
      '  filter: ' + cfg.mediaFilter + ' !important;',
      '}}',
      cfg.dimImages ? [
        'html[' + ATTR_ACTIVE + '="1"] img:hover,',
        'html[' + ATTR_ACTIVE + '="1"] video:hover,',
        'html[' + ATTR_ACTIVE + '="1"] [' + ATTR_BGIMG + '="1"]:hover {{',
        '  filter: ' + cfg.mediaHoverFilter + ' !important;',
        '}}'
      ].join('\n') : '',
      'html[' + ATTR_ACTIVE + '="1"] [' + ATTR_BGIMG + '="1"] img,',
      'html[' + ATTR_ACTIVE + '="1"] [' + ATTR_BGIMG + '="1"] video,',
      'html[' + ATTR_ACTIVE + '="1"] [' + ATTR_BGIMG + '="1"] canvas {{',
      '  filter: none !important;',
      '}}',
      'html[' + ATTR_ACTIVE + '="1"] #__vesper_reader_overlay__ {{',
      '  filter: invert(1) hue-rotate(180deg) !important;',
      '}}'
    ].join('\n');
  }}

  function ensureStyleElement(cfg) {{
    var root = document.documentElement;
    if (!root) return;
    var style = document.getElementById(STYLE_ID);
    if (!style) {{
      style = document.createElement('style');
      style.id = STYLE_ID;
      (document.head || root).appendChild(style);
    }}
    var nextText = buildCSS(cfg);
    if (style.textContent !== nextText) {{
      style.textContent = nextText;
    }}
  }}

  function removeDarkMode() {{
    var root = document.documentElement;
    if (root) root.removeAttribute(ATTR_ACTIVE);
    var style = document.getElementById(STYLE_ID);
    if (style) style.remove();
  }}

  function tagBackgroundImages(rootNode) {{
    if (!rootNode || !document.documentElement || document.documentElement.getAttribute(ATTR_ACTIVE) !== '1') return;
    try {{
      var nodes = rootNode.querySelectorAll ? rootNode.querySelectorAll('[style*="background"], div, section, header, figure, a, span') : [];
      var limit = Math.min(nodes.length, 400);
      for (var i = 0; i < limit; i++) {{
        var el = nodes[i];
        if (!el || el.hasAttribute(ATTR_BGIMG)) continue;
        var bg = window.getComputedStyle(el).backgroundImage;
        if (bg && bg.indexOf('url(') !== -1 && bg.indexOf('data:image/svg+xml') === -1) {{
          var rect = el.getBoundingClientRect();
          if (rect.width >= 36 && rect.height >= 36) {{
            el.setAttribute(ATTR_BGIMG, '1');
          }}
        }}
      }}
    }} catch (e) {{}}
  }}

  function scheduleBackgroundScan() {{
    if (bgScanScheduled) return;
    bgScanScheduled = true;
    window.requestAnimationFrame(function() {{
      bgScanScheduled = false;
      tagBackgroundImages(document.body || document.documentElement);
    }});
  }}

  function evaluateAndApply(cfg, allowNativeCheck) {{
    currentCfg = cfg;
    if (!cfg || !cfg.enabled) {{
      removeDarkMode();
      postStatus('inactive');
      return;
    }}

    if (allowNativeCheck && cfg.respectNativeDarkMode && !cfg.forceOverride && document.body) {{
      if (detectNativeDarkMode()) {{
        removeDarkMode();
        postStatus('skipped_native');
        return;
      }}
    }}

    ensureStyleElement(cfg);
    if (document.documentElement) {{
      document.documentElement.setAttribute(ATTR_ACTIVE, '1');
    }}
    postStatus('applied');
    if (document.body) {{
      scheduleBackgroundScan();
    }}
  }}

  function scheduleNativeRecheck() {{
    if (nativeCheckScheduled || !currentCfg || !currentCfg.enabled) return;
    nativeCheckScheduled = true;
    window.requestAnimationFrame(function() {{
      nativeCheckScheduled = false;
      evaluateAndApply(currentCfg, true);
    }});
  }}

  function installObservers() {{
    if (observerInstalled || !document.documentElement) return;
    observerInstalled = true;
    try {{
      var mo = new MutationObserver(function(mutations) {{
        var themeAttrChanged = false;
        var nodesAdded = false;
        for (var i = 0; i < mutations.length; i++) {{
          var m = mutations[i];
          if (m.type === 'attributes' && (m.target === document.documentElement || m.target === document.body)) {{
            themeAttrChanged = true;
          }} else if (m.type === 'childList' && m.addedNodes && m.addedNodes.length) {{
            nodesAdded = true;
          }}
        }}
        if (themeAttrChanged) scheduleNativeRecheck();
        if (nodesAdded && currentCfg && currentCfg.enabled) scheduleBackgroundScan();
      }});
      mo.observe(document.documentElement, {{
        attributes: true,
        attributeFilter: ['class', 'style', 'data-theme', 'data-color-mode'],
        childList: true,
        subtree: true
      }});
    }} catch (e) {{}}
  }}

  // Expose live update hook strictly inside WKContentWorld.defaultClient.
  window.__vesperDarkModeApply = function(nextCfg) {{
    evaluateAndApply(nextCfg, Boolean(document.body));
  }};

  // Immediate pre-paint application to eliminate white flash on light pages.
  evaluateAndApply(currentCfg, Boolean(document.body));

  document.addEventListener('DOMContentLoaded', function() {{
    evaluateAndApply(currentCfg, true);
    installObservers();
  }}, {{ once: true }});

  window.addEventListener('load', function() {{
    evaluateAndApply(currentCfg, true);
    scheduleBackgroundScan();
  }}, {{ once: true }});
}})();"#
    )
}

pub fn make_live_update_js(state: &DarkModeEffectiveState) -> String {
    let payload_json = encode_payload_json(state);
    format!(
        r#"(function() {{
  if (typeof window.__vesperDarkModeApply === 'function') {{
    window.__vesperDarkModeApply({payload_json});
    return true;
  }}
  return false;
}})();"#
    )
}

// MARK: - Typed UniFFI Exports

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum BrDarkModeMode {
    Auto,
    Always,
    Off,
}

impl From<DarkModeMode> for BrDarkModeMode {
    fn from(v: DarkModeMode) -> Self {
        match v {
            DarkModeMode::Auto => Self::Auto,
            DarkModeMode::Always => Self::Always,
            DarkModeMode::Off => Self::Off,
        }
    }
}

impl From<BrDarkModeMode> for DarkModeMode {
    fn from(v: BrDarkModeMode) -> Self {
        match v {
            BrDarkModeMode::Auto => Self::Auto,
            BrDarkModeMode::Always => Self::Always,
            BrDarkModeMode::Off => Self::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum BrDarkModeTheme {
    Default,
    Midnight,
    Slate,
    Sepia,
}

impl From<DarkModeTheme> for BrDarkModeTheme {
    fn from(v: DarkModeTheme) -> Self {
        match v {
            DarkModeTheme::Default => Self::Default,
            DarkModeTheme::Midnight => Self::Midnight,
            DarkModeTheme::Slate => Self::Slate,
            DarkModeTheme::Sepia => Self::Sepia,
        }
    }
}

impl From<BrDarkModeTheme> for DarkModeTheme {
    fn from(v: BrDarkModeTheme) -> Self {
        match v {
            BrDarkModeTheme::Default => Self::Default,
            BrDarkModeTheme::Midnight => Self::Midnight,
            BrDarkModeTheme::Slate => Self::Slate,
            BrDarkModeTheme::Sepia => Self::Sepia,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum BrDarkModeSiteOverride {
    Inherit,
    On,
    Off,
}

impl From<DarkModeSiteOverride> for BrDarkModeSiteOverride {
    fn from(v: DarkModeSiteOverride) -> Self {
        match v {
            DarkModeSiteOverride::Inherit => Self::Inherit,
            DarkModeSiteOverride::On => Self::On,
            DarkModeSiteOverride::Off => Self::Off,
        }
    }
}

impl From<BrDarkModeSiteOverride> for DarkModeSiteOverride {
    fn from(v: BrDarkModeSiteOverride) -> Self {
        match v {
            BrDarkModeSiteOverride::Inherit => Self::Inherit,
            BrDarkModeSiteOverride::On => Self::On,
            BrDarkModeSiteOverride::Off => Self::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum BrDarkModePageStatus {
    Inactive,
    Applied,
    SkippedNative,
}

impl From<BrDarkModePageStatus> for DarkModePageStatus {
    fn from(v: BrDarkModePageStatus) -> Self {
        match v {
            BrDarkModePageStatus::Inactive => Self::Inactive,
            BrDarkModePageStatus::Applied => Self::Applied,
            BrDarkModePageStatus::SkippedNative => Self::SkippedNative,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BrDarkModeConfig {
    pub mode: BrDarkModeMode,
    pub theme: BrDarkModeTheme,
    pub respect_native_dark_mode: bool,
    pub dim_images: bool,
    pub brightness: f64,
    pub contrast: f64,
}

impl From<BrDarkModeConfig> for DarkModeConfig {
    fn from(c: BrDarkModeConfig) -> Self {
        Self {
            mode: c.mode.into(),
            theme: c.theme.into(),
            respect_native_dark_mode: c.respect_native_dark_mode,
            dim_images: c.dim_images,
            brightness: c.brightness,
            contrast: c.contrast,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BrDarkModeEffectiveState {
    pub enabled: bool,
    pub force_override: bool,
    pub theme: BrDarkModeTheme,
    pub respect_native_dark_mode: bool,
    pub dim_images: bool,
    pub brightness: f64,
    pub contrast: f64,
}

impl From<DarkModeEffectiveState> for BrDarkModeEffectiveState {
    fn from(s: DarkModeEffectiveState) -> Self {
        Self {
            enabled: s.enabled,
            force_override: s.force_override,
            theme: s.theme.into(),
            respect_native_dark_mode: s.respect_native_dark_mode,
            dim_images: s.dim_images,
            brightness: s.brightness,
            contrast: s.contrast,
        }
    }
}

impl From<BrDarkModeEffectiveState> for DarkModeEffectiveState {
    fn from(s: BrDarkModeEffectiveState) -> Self {
        Self {
            enabled: s.enabled,
            force_override: s.force_override,
            theme: s.theme.into(),
            respect_native_dark_mode: s.respect_native_dark_mode,
            dim_images: s.dim_images,
            brightness: s.brightness,
            contrast: s.contrast,
        }
    }
}

#[uniffi::export]
pub fn br_dark_mode_clamp_brightness(value: f64) -> f64 {
    clamp_brightness(value)
}

#[uniffi::export]
pub fn br_dark_mode_clamp_contrast(value: f64) -> f64 {
    clamp_contrast(value)
}

#[uniffi::export]
pub fn br_dark_mode_has_custom_adjustments(brightness: f64, contrast: f64) -> bool {
    has_custom_adjustments(brightness, contrast)
}

#[uniffi::export]
pub fn br_dark_mode_site_override(
    url_string: String,
    overrides: HashMap<String, BrDarkModeSiteOverride>,
) -> BrDarkModeSiteOverride {
    let map: BTreeMap<String, DarkModeSiteOverride> =
        overrides.into_iter().map(|(k, v)| (k, v.into())).collect();
    site_override(&url_string, &map).into()
}

#[uniffi::export]
pub fn br_dark_mode_is_globally_active(config: BrDarkModeConfig, system_is_dark: bool) -> bool {
    let cfg: DarkModeConfig = config.into();
    is_globally_active(&cfg, system_is_dark)
}

#[uniffi::export]
pub fn br_dark_mode_effective_state(
    url_string: String,
    config: BrDarkModeConfig,
    system_is_dark: bool,
    site_overrides: HashMap<String, BrDarkModeSiteOverride>,
) -> BrDarkModeEffectiveState {
    let cfg: DarkModeConfig = config.into();
    let map: BTreeMap<String, DarkModeSiteOverride> = site_overrides
        .into_iter()
        .map(|(k, v)| (k, v.into()))
        .collect();
    effective_state(&url_string, &cfg, system_is_dark, &map).into()
}

#[uniffi::export]
pub fn br_dark_mode_updating_site_override(
    override_val: BrDarkModeSiteOverride,
    raw_host: String,
    overrides: HashMap<String, BrDarkModeSiteOverride>,
) -> HashMap<String, BrDarkModeSiteOverride> {
    let map: BTreeMap<String, DarkModeSiteOverride> =
        overrides.into_iter().map(|(k, v)| (k, v.into())).collect();
    updating_site_override(override_val.into(), &raw_host, &map)
        .into_iter()
        .map(|(k, v)| (k, v.into()))
        .collect()
}

#[uniffi::export]
pub fn br_dark_mode_toggled_site_override(
    url_string: String,
    config: BrDarkModeConfig,
    system_is_dark: bool,
    site_overrides: HashMap<String, BrDarkModeSiteOverride>,
    current_status: BrDarkModePageStatus,
) -> BrDarkModeSiteOverride {
    let cfg: DarkModeConfig = config.into();
    let map: BTreeMap<String, DarkModeSiteOverride> = site_overrides
        .into_iter()
        .map(|(k, v)| (k, v.into()))
        .collect();
    toggled_site_override(
        &url_string,
        &cfg,
        system_is_dark,
        &map,
        current_status.into(),
    )
    .into()
}

#[uniffi::export]
pub fn br_dark_mode_make_user_script_source(state: BrDarkModeEffectiveState) -> String {
    let internal: DarkModeEffectiveState = state.into();
    make_user_script_source(&internal)
}

#[uniffi::export]
pub fn br_dark_mode_make_live_update_js(state: BrDarkModeEffectiveState) -> String {
    let internal: DarkModeEffectiveState = state.into();
    make_live_update_js(&internal)
}

#[derive(Deserialize)]
struct ValueReq {
    value: Option<f64>,
}

#[derive(Deserialize)]
struct AdjustmentsReq {
    brightness: f64,
    contrast: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SiteOverrideReq {
    url_string: String,
    overrides: BTreeMap<String, DarkModeSiteOverride>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GloballyActiveReq {
    config: DarkModeConfig,
    system_is_dark: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EffectiveStateReq {
    url_string: String,
    config: DarkModeConfig,
    system_is_dark: bool,
    site_overrides: BTreeMap<String, DarkModeSiteOverride>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdatingOverrideReq {
    #[serde(rename = "override")]
    override_val: DarkModeSiteOverride,
    raw_host: String,
    overrides: BTreeMap<String, DarkModeSiteOverride>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToggledOverrideReq {
    url_string: String,
    config: DarkModeConfig,
    system_is_dark: bool,
    site_overrides: BTreeMap<String, DarkModeSiteOverride>,
    current_status: DarkModePageStatus,
}

#[derive(Deserialize)]
struct ScriptReq {
    state: DarkModeEffectiveState,
}

#[derive(Serialize)]
struct FloatResp {
    value: f64,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Serialize)]
struct OverrideResp {
    value: DarkModeSiteOverride,
}

#[derive(Serialize)]
struct OverridesResp {
    overrides: BTreeMap<String, DarkModeSiteOverride>,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "dark_mode.clamp_brightness" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = req.value.map(clamp_brightness).unwrap_or(1.0);
            serde_json::to_string(&FloatResp { value }).map_err(|e| e.to_string())
        }
        "dark_mode.clamp_contrast" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = req.value.map(clamp_contrast).unwrap_or(1.0);
            serde_json::to_string(&FloatResp { value }).map_err(|e| e.to_string())
        }
        "dark_mode.has_custom_adjustments" => {
            let req: AdjustmentsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: has_custom_adjustments(req.brightness, req.contrast),
            })
            .map_err(|e| e.to_string())
        }
        "dark_mode.site_override" => {
            let req: SiteOverrideReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = site_override(&req.url_string, &req.overrides);
            serde_json::to_string(&OverrideResp { value }).map_err(|e| e.to_string())
        }
        "dark_mode.is_globally_active" => {
            let req: GloballyActiveReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = is_globally_active(&req.config, req.system_is_dark);
            serde_json::to_string(&BoolResp { value }).map_err(|e| e.to_string())
        }
        "dark_mode.effective_state" => {
            let req: EffectiveStateReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let state = effective_state(
                &req.url_string,
                &req.config,
                req.system_is_dark,
                &req.site_overrides,
            );
            serde_json::to_string(&state).map_err(|e| e.to_string())
        }
        "dark_mode.updating_site_override" => {
            let req: UpdatingOverrideReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let overrides = updating_site_override(req.override_val, &req.raw_host, &req.overrides);
            serde_json::to_string(&OverridesResp { overrides }).map_err(|e| e.to_string())
        }
        "dark_mode.toggled_site_override" => {
            let req: ToggledOverrideReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = toggled_site_override(
                &req.url_string,
                &req.config,
                req.system_is_dark,
                &req.site_overrides,
                req.current_status,
            );
            serde_json::to_string(&OverrideResp { value }).map_err(|e| e.to_string())
        }
        "dark_mode.make_user_script_source" => {
            let req: ScriptReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: make_user_script_source(&req.state),
            })
            .map_err(|e| e.to_string())
        }
        "dark_mode.make_live_update_js" => {
            let req: ScriptReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: make_live_update_js(&req.state),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown dark_mode op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamping_and_effective_state() {
        assert_eq!(clamp_brightness(5.0), MAX_BRIGHTNESS);
        assert_eq!(clamp_contrast(0.1), MIN_CONTRAST);
        assert_eq!(clamp_brightness(f64::NAN), 1.0);
        assert_eq!(clamp_contrast(f64::INFINITY), 1.0);

        let cfg = DarkModeConfig {
            mode: DarkModeMode::Always,
            theme: DarkModeTheme::Sepia,
            respect_native_dark_mode: true,
            dim_images: true,
            brightness: 1.05,
            contrast: 1.1,
        };
        let ext = effective_state(
            "webkit-extension://abc123/popup.html",
            &cfg,
            true,
            &BTreeMap::new(),
        );
        assert!(!ext.enabled);

        let web = effective_state("https://example.com", &cfg, false, &BTreeMap::new());
        assert!(web.enabled);
        assert!(!web.force_override);

        let script = make_user_script_source(&web);
        assert!(script.contains("sepia(0.18)"));
        assert!(script.contains("brightness(0.88)"));
        assert!(script.contains("#1d1a16"));
        assert!(script.contains("#__vesper_reader_overlay__"));

        let live = make_live_update_js(&DarkModeEffectiveState::disabled());
        assert!(live.contains("\"enabled\":false"));
    }

    #[test]
    fn smart_toggle_and_overrides() {
        let cfg = DarkModeConfig {
            mode: DarkModeMode::Auto,
            theme: DarkModeTheme::Default,
            respect_native_dark_mode: true,
            dim_images: true,
            brightness: 1.0,
            contrast: 1.0,
        };
        let empty = BTreeMap::new();
        assert_eq!(
            toggled_site_override(
                "https://example.com",
                &cfg,
                true,
                &empty,
                DarkModePageStatus::Applied
            ),
            DarkModeSiteOverride::Off
        );
        assert_eq!(
            toggled_site_override(
                "https://example.com",
                &cfg,
                true,
                &empty,
                DarkModePageStatus::SkippedNative
            ),
            DarkModeSiteOverride::On
        );
    }
}
