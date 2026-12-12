//! Custom App manifest, capabilities, mounts, and file validation/editing,
//! ported from `server/internal/customapps/manifest.go`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{Mode, stricter};

use crate::customapps::sqlite::classify_sql;

pub const MAX_FILES: usize = 100;
pub const MAX_TOTAL_FILE_BYTES: usize = 10 << 20;
pub const MAX_BUNDLE_BYTES: usize = 20 << 20;
pub const MAX_DEPENDENCIES: usize = 40;
pub const MAX_NIX_PACKAGES: usize = 32;
pub const MAX_SQLITE_BYTES: usize = 100 << 20;
pub const MAX_NAME_RUNES: usize = 80;
pub const MAX_DESCRIPTION_RUNES: usize = 500;
pub const MAX_INSTRUCTIONS: usize = 4000;
pub const MAX_NAV_ITEMS: usize = 32;
pub const MAX_MOUNTS: usize = 16;
pub const MAX_MOUNT_PATH_BYTES: usize = 1024;
pub const MAX_MOUNT_DESCRIPTION_RUNES: usize = 200;

pub const TOOL_SCOPE_CHATS: &str = "chats";
pub const TOOL_SCOPE_APP_ONLY: &str = "app_only";

/// Number of versions retained per app; older versions are pruned on every save.
pub const MAX_STORED_VERSIONS: usize = 10;

/// Bounds the find/replace edits one update may carry.
pub const MAX_EDITS_PER_UPDATE: usize = 100;

#[allow(clippy::expect_used)]
static SLUG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,47}$").expect("static regex"));
#[allow(clippy::expect_used)]
static ICON_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,31}$").expect("static regex"));
#[allow(clippy::expect_used)]
static MCP_CAP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^mcp:([a-z0-9][a-z0-9-]{0,63}):(\*|[A-Za-z0-9_.:-]{1,128})$")
        .expect("static regex")
});
#[allow(clippy::expect_used)]
static SECRET_CAP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^secret:(\*|[a-z0-9][a-z0-9-]{0,35})$").expect("static regex"));
#[allow(clippy::expect_used)]
static NIX_PKG_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$").expect("static regex"));
#[allow(clippy::expect_used)]
static NIX_CAP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^nix:([A-Za-z0-9][A-Za-z0-9._+-]{0,63})$").expect("static regex")
});
#[allow(clippy::expect_used)]
static NPM_PKG_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(@[a-z0-9][a-z0-9._-]{0,63}/)?[a-z0-9][a-z0-9._-]{0,63}$").expect("static regex")
});
#[allow(clippy::expect_used)]
static NPM_VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9A-Za-z.^~>=<|*+ _-]{1,64}$").expect("static regex"));
#[allow(clippy::expect_used)]
static MOUNT_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,47}$").expect("static regex"));
#[allow(clippy::expect_used)]
pub(crate) static TOOL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.:-]{1,128}$").expect("static regex"));

/// Protects built-in workbench routes; `"finance"` is explicitly allowed.
const RESERVED_SLUGS: &[&str] = &["docs", "slides", "designs", "sheets", "new"];

const ALLOWED_EXTS: &[&str] = &[
    ".tsx", ".ts", ".jsx", ".js", ".mjs", ".cjs", ".css", ".sql", ".json", ".py", ".go", ".rs",
    ".sh", ".rb", ".toml", ".yaml", ".yml", ".txt", ".md", ".svg",
];

fn is_empty_str(s: &str) -> bool {
    s.is_empty()
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavItem {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Map<String, Value>,
}

pub type Capabilities = BTreeMap<String, Mode>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub description: String,
}

pub type Mounts = BTreeMap<String, String>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeFeedSpec {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub category: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub title: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub accent: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub query: String,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub priority: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub refresh_seconds: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub entry: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub mcp_entry: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub headless: bool,
    #[serde(default)]
    pub tool_scope: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub instructions: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nav: Vec<NavItem>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nix_packages: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requested_capabilities: Capabilities,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requested_mounts: Vec<MountRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_feed: Option<HomeFeedSpec>,
}

/// Returned when a capability is configured as `requires_approval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{}", if .summary.is_empty() { format!("approval required for {}", .capability) } else { .summary.clone() })]
pub struct ApprovalRequiredError {
    pub capability: String,
    pub summary: String,
}

pub fn valid_slug(slug: &str) -> Result<String, AppError> {
    let s = slug.trim();
    if !SLUG_RE.is_match(s) {
        return Err(AppError::invalid(
            "slug",
            "must be 1–48 lowercase letters, digits, or hyphens starting with a letter or digit",
        ));
    }
    if RESERVED_SLUGS.contains(&s) {
        return Err(AppError::invalid(
            "slug",
            format!("{s:?} is a reserved built-in app route"),
        ));
    }
    Ok(s.to_string())
}

pub fn validate_name(name: &str) -> Result<String, AppError> {
    let s = name.trim();
    let n = s.chars().count();
    if !(1..=MAX_NAME_RUNES).contains(&n) {
        return Err(AppError::invalid("name", "must be 1–80 characters"));
    }
    Ok(s.to_string())
}

pub fn validate_description(desc: &str) -> Result<String, AppError> {
    let s = desc.trim();
    if s.chars().count() > MAX_DESCRIPTION_RUNES {
        return Err(AppError::invalid(
            "description",
            "must be at most 500 characters",
        ));
    }
    Ok(s.to_string())
}

pub fn validate_icon(icon: &str) -> Result<String, AppError> {
    let s = icon.trim();
    if s.is_empty() {
        return Ok("dashboard".to_string());
    }
    if !ICON_RE.is_match(s) {
        return Err(AppError::invalid("icon", "invalid icon name"));
    }
    Ok(s.to_string())
}

pub fn valid_nix_package(name: &str) -> Result<String, AppError> {
    let s = name.trim();
    if s == "." || s == ".." || s.contains("..") || !NIX_PKG_NAME_RE.is_match(s) {
        return Err(AppError::invalid(
            "packages",
            format!("invalid nix package name {name:?}"),
        ));
    }
    Ok(s.to_string())
}

pub fn valid_npm_dependency(name: &str, version: &str) -> Result<(String, String), AppError> {
    let pkg = name.trim();
    if !NPM_PKG_NAME_RE.is_match(pkg) || pkg.contains("..") || pkg.starts_with("@vesper/") {
        return Err(AppError::invalid(
            "dependencies",
            format!("invalid npm package name {name:?}"),
        ));
    }
    let ver = version.trim();
    if ver.is_empty()
        || !NPM_VERSION_RE.is_match(ver)
        || ver.contains([':', '/', '\\', '@'])
        || ver.contains("..")
    {
        return Err(AppError::invalid(
            "dependencies",
            format!(
                "invalid version range {version:?} for {pkg:?} (use semver or registry dist-tag, not URLs or file paths)"
            ),
        ));
    }
    Ok((pkg.to_string(), ver.to_string()))
}

pub fn normalize_dependencies(
    deps: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, AppError> {
    if deps.is_empty() {
        return Ok(BTreeMap::new());
    }
    if deps.len() > MAX_DEPENDENCIES {
        return Err(AppError::invalid(
            "dependencies",
            format!("at most {MAX_DEPENDENCIES} npm dependencies allowed"),
        ));
    }
    let mut out = BTreeMap::new();
    for (raw_name, raw_ver) in deps {
        let (pkg, ver) = valid_npm_dependency(raw_name, raw_ver)?;
        if out.contains_key(&pkg) {
            return Err(AppError::invalid(
                "dependencies",
                format!("duplicate dependency {pkg:?}"),
            ));
        }
        out.insert(pkg, ver);
    }
    Ok(out)
}

pub fn valid_mount_name(name: &str) -> Result<String, AppError> {
    let s = name.trim();
    if !MOUNT_NAME_RE.is_match(s) {
        return Err(AppError::invalid(
            "mounts",
            format!(
                "mount name {name:?} must be 1–48 lowercase letters, digits, hyphens, or underscores starting with a letter or digit"
            ),
        ));
    }
    Ok(s.to_string())
}

pub fn valid_capability_key(key: &str) -> Result<(), AppError> {
    match key {
        "app.sql:read" | "app.sql:write" | "app.http:outbound" | "app.ws:outbound"
        | "app.media:download" | "app.media:relay" | "vesper.api:read" | "vesper.api:write"
        | "os.notifications" | "os.clipboard" | "os.file_picker" => Ok(()),
        _ => {
            if MCP_CAP_RE.is_match(key) || SECRET_CAP_RE.is_match(key) {
                return Ok(());
            }
            if let Some(caps) = NIX_CAP_RE.captures(key)
                && let Some(m) = caps.get(1)
                && m.as_str() != "."
                && m.as_str() != ".."
            {
                return Ok(());
            }
            Err(AppError::invalid(
                "capabilities",
                format!("unknown capability {key:?}"),
            ))
        }
    }
}

pub fn normalize_mounts(mounts: &Mounts) -> Result<Mounts, AppError> {
    if mounts.len() > MAX_MOUNTS {
        return Err(AppError::invalid(
            "mounts",
            format!("at most {MAX_MOUNTS} mounts allowed"),
        ));
    }
    let mut out = Mounts::new();
    for (raw_name, raw_path) in mounts {
        let name = valid_mount_name(raw_name)?;
        let p = raw_path.trim();
        if p.is_empty() {
            continue;
        }
        if p.len() > MAX_MOUNT_PATH_BYTES || p.contains(['\0', '\r', '\n']) {
            return Err(AppError::invalid(
                "mounts",
                format!("mount {name:?} has an invalid path"),
            ));
        }
        let is_abs = Path::new(p).is_absolute();
        let is_home_rel = p.starts_with("~/") && p.len() > 2;
        if !is_abs && !is_home_rel {
            return Err(AppError::invalid(
                "mounts",
                format!("mount {name:?} path must be an absolute path or ~/..."),
            ));
        }
        if out.contains_key(&name) {
            return Err(AppError::invalid(
                "mounts",
                format!("duplicate mount name {name:?}"),
            ));
        }
        out.insert(name, p.to_string());
    }
    Ok(out)
}

pub fn valid_mode(mode: &Mode) -> Result<(), AppError> {
    match mode {
        Mode::Allowed | Mode::RequiresApproval | Mode::Denied => Ok(()),
        Mode::Invalid(_) => Err(AppError::invalid(
            "capabilities",
            "mode must be allowed, requires_approval, or denied",
        )),
    }
}

pub fn normalize_capabilities(caps: &Capabilities) -> Result<Capabilities, AppError> {
    let mut out = Capabilities::new();
    out.insert("app.sql:read".to_string(), Mode::Allowed);
    out.insert("app.sql:write".to_string(), Mode::Allowed);
    for (k, v) in caps {
        valid_capability_key(k)?;
        valid_mode(v)?;
        out.insert(k.clone(), v.clone());
    }
    Ok(out)
}

/// Returns the effective permission mode for `key`.
pub fn mode_for(caps: &Capabilities, key: &str) -> Mode {
    let exact = caps.get(key);
    if let Some(m) = MCP_CAP_RE.captures(key)
        && let (Some(slug), Some(tool)) = (m.get(1), m.get(2))
        && tool.as_str() != "*"
    {
        let wild_key = format!("mcp:{}:*", slug.as_str());
        let wild = caps.get(&wild_key);
        return match (wild, exact) {
            (Some(w), Some(e)) => stricter(w.clone(), e.clone()),
            (Some(w), None) => w.clone(),
            (None, Some(e)) => e.clone(),
            (None, None) => Mode::Denied,
        };
    }
    if let Some(m) = SECRET_CAP_RE.captures(key)
        && let Some(sec) = m.get(1)
        && sec.as_str() != "*"
    {
        let wild = caps.get("secret:*");
        return match (wild, exact) {
            (Some(w), Some(e)) => stricter(w.clone(), e.clone()),
            (Some(w), None) => w.clone(),
            (None, Some(e)) => e.clone(),
            (None, None) => Mode::Denied,
        };
    }
    if let Some(e) = exact {
        return e.clone();
    }
    if key == "app.sql:read" || key == "app.sql:write" {
        return Mode::Allowed;
    }
    Mode::Denied
}

pub fn default_capabilities(requested: &Capabilities) -> Capabilities {
    let mut out = Capabilities::new();
    out.insert("app.sql:read".to_string(), Mode::Allowed);
    out.insert("app.sql:write".to_string(), Mode::Allowed);
    for (k, v) in requested {
        if valid_capability_key(k).is_err() || valid_mode(v).is_err() {
            continue;
        }
        let mut mode = v.clone();
        if !k.starts_with("app.sql:") && mode == Mode::Allowed {
            mode = Mode::RequiresApproval;
        }
        out.insert(k.clone(), mode);
    }
    out
}

/// Cleans a POSIX-style relative path identically to Go's `path.Clean`.
pub(crate) fn clean_posix_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(&last) = parts.last() {
                    if last == ".." {
                        parts.push("..");
                    } else {
                        parts.pop();
                    }
                } else {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

pub fn normalize_files(
    files: &HashMap<String, String>,
) -> Result<HashMap<String, String>, AppError> {
    if files.is_empty() {
        return Err(AppError::invalid(
            "files",
            "at least one source file is required",
        ));
    }
    if files.len() > MAX_FILES {
        return Err(AppError::invalid(
            "files",
            format!("at most {MAX_FILES} files allowed"),
        ));
    }
    let mut out = HashMap::with_capacity(files.len());
    let mut total: usize = 0;
    for (raw_name, content) in files {
        if raw_name.contains('\0') || raw_name.contains('\\') {
            return Err(AppError::invalid(
                "files",
                format!("invalid filename {raw_name:?}"),
            ));
        }
        let name = clean_posix_path(raw_name.trim().trim_start_matches('/'));
        if name.is_empty() || name == "." || name.starts_with("..") || name.contains("/../") {
            return Err(AppError::invalid(
                "files",
                format!("invalid relative path {raw_name:?}"),
            ));
        }
        let ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_ascii_lowercase()))
            .unwrap_or_default();
        if !ALLOWED_EXTS.contains(&ext.as_str()) {
            return Err(AppError::invalid(
                "files",
                format!("unsupported file extension on {name:?}"),
            ));
        }
        if out.contains_key(&name) {
            return Err(AppError::invalid(
                "files",
                format!("duplicate file {name:?}"),
            ));
        }
        total += content.len();
        if total > MAX_TOTAL_FILE_BYTES {
            return Err(AppError::invalid(
                "files",
                format!(
                    "total source size exceeds {} MB",
                    MAX_TOTAL_FILE_BYTES >> 20
                ),
            ));
        }
        out.insert(name, content.clone());
    }
    Ok(out)
}

/// Replaces `find` with `replace` in one existing source file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEdit {
    pub path: String,
    pub find: String,
    pub replace: String,
    #[serde(default)]
    pub replace_all: bool,
}

/// Returns a copy of `files` with `edits` applied in order.
pub fn apply_edits(
    files: &HashMap<String, String>,
    edits: &[FileEdit],
) -> Result<HashMap<String, String>, AppError> {
    if edits.len() > MAX_EDITS_PER_UPDATE {
        return Err(AppError::invalid(
            "edits",
            format!("at most {MAX_EDITS_PER_UPDATE} edits per update"),
        ));
    }
    let mut out = files.clone();
    for (i, e) in edits.iter().enumerate() {
        let name = clean_posix_path(e.path.trim().trim_start_matches('/'));
        let Some(content) = out.get(&name).cloned() else {
            return Err(AppError::invalid(
                "edits",
                format!("edit {}: {:?} is not a file in this app", i + 1, e.path),
            ));
        };
        if e.find.is_empty() {
            return Err(AppError::invalid(
                "edits",
                format!("edit {}: find text is required", i + 1),
            ));
        }
        let count = content.matches(&e.find).count();
        if count == 0 {
            return Err(AppError::invalid(
                "edits",
                format!("edit {}: find text not found in {name}", i + 1),
            ));
        }
        if count > 1 && !e.replace_all {
            return Err(AppError::invalid(
                "edits",
                format!(
                    "edit {}: find text matches {count} times in {name}; include more surrounding text or set replace_all",
                    i + 1
                ),
            ));
        }
        out.insert(name, content.replace(&e.find, &e.replace));
    }
    Ok(out)
}

pub fn normalize_manifest(
    mut m: Manifest,
    files: &HashMap<String, String>,
) -> Result<Manifest, AppError> {
    if m.headless {
        m.entry = String::new();
    } else {
        m.entry = m.entry.trim().to_string();
        if m.entry.is_empty() {
            m.entry = "app.tsx".to_string();
        }
        m.entry = clean_posix_path(m.entry.trim_start_matches('/'));
        if !files.contains_key(&m.entry) {
            return Err(AppError::invalid(
                "manifest",
                format!("entry file {:?} not found in files", m.entry),
            ));
        }
    }
    m.mcp_entry = m.mcp_entry.trim().to_string();
    if !m.mcp_entry.is_empty() {
        m.mcp_entry = clean_posix_path(m.mcp_entry.trim_start_matches('/'));
        if !files.contains_key(&m.mcp_entry) {
            return Err(AppError::invalid(
                "manifest",
                format!("mcp_entry file {:?} not found in files", m.mcp_entry),
            ));
        }
    } else if files.contains_key("server.ts") {
        m.mcp_entry = "server.ts".to_string();
    } else if m.headless && files.contains_key("mcp.ts") {
        m.mcp_entry = "mcp.ts".to_string();
    } else if files.contains_key("server.js") {
        m.mcp_entry = "server.js".to_string();
    }
    if m.headless && m.mcp_entry.is_empty() {
        return Err(AppError::invalid(
            "mcp_entry",
            "headless custom apps require an MCP server entry file (e.g. server.ts)",
        ));
    }

    m.tool_scope = m.tool_scope.trim().to_string();
    if m.tool_scope.is_empty() {
        m.tool_scope = TOOL_SCOPE_CHATS.to_string();
    }
    if m.tool_scope != TOOL_SCOPE_CHATS && m.tool_scope != TOOL_SCOPE_APP_ONLY {
        return Err(AppError::invalid(
            "manifest",
            "tool_scope must be chats or app_only",
        ));
    }

    m.instructions = m.instructions.trim().to_string();
    if m.instructions.chars().count() > MAX_INSTRUCTIONS {
        return Err(AppError::invalid(
            "manifest",
            format!("instructions exceed {MAX_INSTRUCTIONS} characters"),
        ));
    }

    if m.nav.len() > MAX_NAV_ITEMS {
        return Err(AppError::invalid(
            "manifest",
            format!("at most {MAX_NAV_ITEMS} nav items allowed"),
        ));
    }
    let mut seen_nav = HashSet::with_capacity(m.nav.len());
    for (i, nav) in m.nav.iter_mut().enumerate() {
        nav.id = nav.id.trim().to_string();
        nav.label = nav.label.trim().to_string();
        nav.icon = nav.icon.trim().to_string();
        if nav.id.is_empty() || nav.id.len() > 48 {
            return Err(AppError::invalid(
                "manifest",
                format!("nav[{i}].id must be 1–48 chars"),
            ));
        }
        if nav.label.is_empty() || nav.label.len() > 48 {
            return Err(AppError::invalid(
                "manifest",
                format!("nav[{i}].label must be 1–48 chars"),
            ));
        }
        if !nav.icon.is_empty() && !ICON_RE.is_match(&nav.icon) {
            return Err(AppError::invalid(
                "manifest",
                format!("nav[{i}].icon invalid"),
            ));
        }
        if !seen_nav.insert(nav.id.clone()) {
            return Err(AppError::invalid(
                "manifest",
                format!("duplicate nav id {:?}", nav.id),
            ));
        }
    }

    if !m.dependencies.is_empty() {
        m.dependencies = normalize_dependencies(&m.dependencies)?;
    }

    if !m.nix_packages.is_empty() {
        if m.nix_packages.len() > MAX_NIX_PACKAGES {
            return Err(AppError::invalid(
                "nix_packages",
                format!("at most {MAX_NIX_PACKAGES} Nix packages allowed"),
            ));
        }
        let mut seen_nix = HashSet::with_capacity(m.nix_packages.len());
        let mut clean_nix = Vec::with_capacity(m.nix_packages.len());
        for raw in &m.nix_packages {
            let pkg = valid_nix_package(raw)?;
            if seen_nix.insert(pkg.clone()) {
                clean_nix.push(pkg);
            }
        }
        for pkg in &clean_nix {
            let cap_key = format!("nix:{pkg}");
            m.requested_capabilities
                .entry(cap_key)
                .or_insert(Mode::RequiresApproval);
        }
        m.nix_packages = clean_nix;
    }

    for (k, v) in &m.requested_capabilities {
        valid_capability_key(k)?;
        valid_mode(v)?;
    }

    if m.requested_mounts.len() > MAX_MOUNTS {
        return Err(AppError::invalid(
            "manifest",
            format!("at most {MAX_MOUNTS} requested mounts allowed"),
        ));
    }
    let mut seen_mounts = HashSet::with_capacity(m.requested_mounts.len());
    for (i, mr) in m.requested_mounts.iter_mut().enumerate() {
        let name = valid_mount_name(&mr.name).map_err(|_| {
            AppError::invalid("manifest", format!("requested_mounts[{i}].name invalid"))
        })?;
        if !seen_mounts.insert(name.clone()) {
            return Err(AppError::invalid(
                "manifest",
                format!("duplicate requested mount {name:?}"),
            ));
        }
        mr.name = name;
        mr.description = mr.description.trim().to_string();
        if mr.description.chars().count() > MAX_MOUNT_DESCRIPTION_RUNES {
            return Err(AppError::invalid(
                "manifest",
                format!(
                    "requested_mounts[{i}].description exceeds {MAX_MOUNT_DESCRIPTION_RUNES} characters"
                ),
            ));
        }
    }

    if let Some(hf) = m.home_feed.take() {
        m.home_feed = Some(normalize_home_feed_spec(hf)?);
    }

    Ok(m)
}

pub fn normalize_home_feed_spec(mut input: HomeFeedSpec) -> Result<HomeFeedSpec, AppError> {
    input.category = input.category.trim().to_ascii_lowercase();
    if input.category.is_empty() {
        input.category = "general".to_string();
    }
    if !matches!(
        input.category.as_str(),
        "personal" | "engineering" | "general"
    ) {
        return Err(AppError::invalid(
            "manifest",
            "home_feed.category must be personal, engineering, or general",
        ));
    }

    input.kind = input.kind.trim().to_ascii_lowercase();
    if input.kind.is_empty() {
        input.kind = "list".to_string();
    }
    if !matches!(
        input.kind.as_str(),
        "metric" | "list" | "timeline" | "alert" | "checklist"
    ) {
        return Err(AppError::invalid(
            "manifest",
            "home_feed.kind must be metric, list, timeline, alert, or checklist",
        ));
    }

    input.title = input.title.trim().to_string();
    if input.title.chars().count() > 120 {
        return Err(AppError::invalid(
            "manifest",
            "home_feed.title exceeds 120 characters",
        ));
    }
    input.subtitle = input.subtitle.trim().to_string();
    if input.subtitle.chars().count() > 240 {
        return Err(AppError::invalid(
            "manifest",
            "home_feed.subtitle exceeds 240 characters",
        ));
    }
    input.accent = input.accent.trim().to_ascii_lowercase();
    if !input.accent.is_empty()
        && !matches!(
            input.accent.as_str(),
            "accent" | "green" | "blue" | "amber" | "orange" | "pink" | "teal" | "red"
        )
    {
        return Err(AppError::invalid("manifest", "home_feed.accent invalid"));
    }

    input.query = input.query.trim().to_string();
    if !input.query.is_empty() {
        if input.query.len() > 4000 {
            return Err(AppError::invalid(
                "manifest",
                "home_feed.query exceeds 4000 characters",
            ));
        }
        let read_only = classify_sql(&input.query).map_err(|e| {
            AppError::invalid("manifest", format!("home_feed.query invalid SQL: {e}"))
        })?;
        if !read_only {
            return Err(AppError::invalid(
                "manifest",
                "home_feed.query must be read-only SQL",
            ));
        }
    }

    if input.priority == 0 {
        input.priority = 50;
    }
    if input.priority < 0 || input.priority > 100 {
        return Err(AppError::invalid(
            "manifest",
            "home_feed.priority must be 0–100",
        ));
    }
    if input.refresh_seconds < 0 {
        input.refresh_seconds = 0;
    }
    Ok(input)
}

pub(crate) fn decode_mounts(raw: &Value) -> Mounts {
    serde_json::from_value(raw.clone()).unwrap_or_default()
}

pub(crate) fn decode_manifest(raw: &Value) -> Manifest {
    let mut m: Manifest = serde_json::from_value(raw.clone()).unwrap_or_default();
    if !m.headless && m.entry.is_empty() {
        m.entry = "app.tsx".to_string();
    }
    if m.tool_scope.is_empty() {
        m.tool_scope = TOOL_SCOPE_CHATS.to_string();
    }
    m
}

pub(crate) fn decode_capabilities(raw: &Value) -> Capabilities {
    let mut caps = Capabilities::new();
    caps.insert("app.sql:read".to_string(), Mode::Allowed);
    caps.insert("app.sql:write".to_string(), Mode::Allowed);
    if let Ok(parsed) = serde_json::from_value::<Capabilities>(raw.clone()) {
        for (k, v) in parsed {
            caps.insert(k, v);
        }
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_and_capability_validation() {
        assert_eq!(valid_slug("finance").unwrap(), "finance");
        assert!(valid_slug("docs").is_err());
        assert!(valid_slug("Bad_Slug").is_err());

        assert!(valid_capability_key("app.sql:read").is_ok());
        assert!(valid_capability_key("mcp:github:list_prs").is_ok());
        assert!(valid_capability_key("secret:stripe").is_ok());
        assert!(valid_capability_key("nix:python3").is_ok());
        assert!(valid_capability_key("bogus:cap").is_err());

        let mut caps = Capabilities::new();
        caps.insert("mcp:gh:*".to_string(), Mode::RequiresApproval);
        caps.insert("mcp:gh:merge".to_string(), Mode::Denied);
        assert_eq!(mode_for(&caps, "mcp:gh:merge"), Mode::Denied);
        assert_eq!(mode_for(&caps, "mcp:gh:list"), Mode::RequiresApproval);
        assert_eq!(mode_for(&caps, "app.sql:read"), Mode::Allowed);
        assert_eq!(mode_for(&caps, "app.http:outbound"), Mode::Denied);
    }

    #[test]
    fn apply_edits_works_and_validates() {
        let mut files = HashMap::new();
        files.insert(
            "app.tsx".to_string(),
            "const a = 1;\nconst b = 2;\n".to_string(),
        );

        let edited = apply_edits(
            &files,
            &[FileEdit {
                path: "app.tsx".to_string(),
                find: "const a = 1;".to_string(),
                replace: "const a = 42;".to_string(),
                replace_all: false,
            }],
        )
        .unwrap();
        assert_eq!(edited["app.tsx"], "const a = 42;\nconst b = 2;\n");

        // Ambiguous match without replace_all fails
        let mut dup = HashMap::new();
        dup.insert("app.tsx".to_string(), "foo foo".to_string());
        assert!(
            apply_edits(
                &dup,
                &[FileEdit {
                    path: "app.tsx".to_string(),
                    find: "foo".to_string(),
                    replace: "bar".to_string(),
                    replace_all: false,
                }],
            )
            .is_err()
        );
        let replaced_all = apply_edits(
            &dup,
            &[FileEdit {
                path: "app.tsx".to_string(),
                find: "foo".to_string(),
                replace: "bar".to_string(),
                replace_all: true,
            }],
        )
        .unwrap();
        assert_eq!(replaced_all["app.tsx"], "bar bar");
    }

    #[test]
    fn headless_manifest_validation_and_autodetect() {
        // Accepts { "server.ts": "..." } with no app.tsx and auto-selects server.ts
        let files = HashMap::from([("server.ts".to_string(), "export default {};".to_string())]);
        let m = normalize_manifest(
            Manifest {
                headless: true,
                entry: "app.tsx".to_string(),
                ..Default::default()
            },
            &files,
        )
        .unwrap();
        assert!(m.headless);
        assert_eq!(m.entry, "");
        assert_eq!(m.mcp_entry, "server.ts");

        // Auto-selects mcp.ts when server.ts is absent
        let mcp_files = HashMap::from([("mcp.ts".to_string(), "export default {};".to_string())]);
        let m_mcp = normalize_manifest(
            Manifest {
                headless: true,
                ..Default::default()
            },
            &mcp_files,
        )
        .unwrap();
        assert_eq!(m_mcp.entry, "");
        assert_eq!(m_mcp.mcp_entry, "mcp.ts");

        // Rejects headless apps with no MCP entry file
        let no_mcp_files = HashMap::from([("README.md".to_string(), "# hello".to_string())]);
        let err = normalize_manifest(
            Manifest {
                headless: true,
                ..Default::default()
            },
            &no_mcp_files,
        )
        .unwrap_err();
        assert!(matches!(err, AppError::Invalid { ref field, .. } if field == "mcp_entry"));

        // decode_manifest keeps entry empty when headless is true
        let encoded = serde_json::to_value(&m).unwrap();
        assert_eq!(encoded["headless"], serde_json::json!(true));
        let decoded = decode_manifest(&encoded);
        assert!(decoded.headless);
        assert_eq!(decoded.entry, "");

        // Non-headless manifest still requires app.tsx and omits headless when false
        let non_headless = Manifest::default();
        let non_headless_json = serde_json::to_value(&non_headless).unwrap();
        assert!(non_headless_json.get("headless").is_none());
        assert!(normalize_manifest(non_headless, &files).is_err());
    }
}
