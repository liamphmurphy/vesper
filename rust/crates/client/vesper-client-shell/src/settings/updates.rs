//! Semver parsing/comparison, GitHub release feed picking, SHA-256 checksum & codesign Team ID
//! parsing, in-place install eligibility, and version transitions (`Updates.swift`, `UpdateCheck.swift`).

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

/// Parsed semantic version (`major.minor.patch[-pre]`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetParsedVersion {
    pub major: i64,
    pub minor: i64,
    pub patch: i64,
    pub pre: String,
}

/// A validated update release returned by `sh_set_updates_pick`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetUpdateInfo {
    pub version: String,
    pub url: String,
    pub name: String,
    pub dmg_url: Option<String>,
    pub sha256_url: Option<String>,
}

pub const DMG_ASSET_NAME: &str = "Vesper-arm64.dmg";
pub const DMG_SHA256_ASSET_NAME: &str = "Vesper-arm64.dmg.sha256";
pub const CLIENT_DMG_ASSET_NAME: &str = "Vesper-arm64-client.dmg";

const TRUSTED_ASSET_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

fn parse_version_str(raw: &str) -> Option<ShSetParsedVersion> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"^v?(\d{1,6})\.(\d{1,6})\.(\d{1,6})(?:-([0-9A-Za-z.-]{1,64}))?(?:\+[0-9A-Za-z.-]+)?$",
        )
        .unwrap()
    });
    let t = raw.trim();
    let caps = re.captures(t)?;
    let major: i64 = caps.get(1)?.as_str().parse().ok()?;
    let minor: i64 = caps.get(2)?.as_str().parse().ok()?;
    let patch: i64 = caps.get(3)?.as_str().parse().ok()?;
    let pre = caps
        .get(4)
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();
    Some(ShSetParsedVersion {
        major,
        minor,
        patch,
        pre,
    })
}

fn compare_versions_str(a: &str, b: &str) -> i64 {
    let (Some(pa), Some(pb)) = (parse_version_str(a), parse_version_str(b)) else {
        return 0;
    };
    for (x, y) in [
        (pa.major, pb.major),
        (pa.minor, pb.minor),
        (pa.patch, pb.patch),
    ] {
        if x != y {
            return if x < y { -1 } else { 1 };
        }
    }
    if pa.pre == pb.pre {
        return 0;
    }
    if pa.pre.is_empty() {
        return 1;
    }
    if pb.pre.is_empty() {
        return -1;
    }
    let a16: Vec<u16> = pa.pre.encode_utf16().collect();
    let b16: Vec<u16> = pb.pre.encode_utf16().collect();
    if a16 < b16 { -1 } else { 1 }
}

fn parse_url_scheme_host(raw: &str) -> Option<(String, String)> {
    let s = raw.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    let sep = s.find("://")?;
    let scheme = s[..sep].to_ascii_lowercase();
    let after = &s[sep + 3..];
    let authority_end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let authority = &after[..authority_end];
    if authority.is_empty() {
        return None;
    }
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        let close = stripped.find(']')?;
        &stripped[..close]
    } else {
        host_port.split(':').next()?
    }
    .to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some((scheme, host))
}

fn is_trusted_asset_url_str(raw: &str, feed_host: Option<&str>) -> bool {
    let Some((scheme, host)) = parse_url_scheme_host(raw) else {
        return false;
    };
    if scheme != "https" {
        return false;
    }
    if TRUSTED_ASSET_HOSTS.contains(&host.as_str()) {
        return true;
    }
    if let Some(fh) = feed_host.map(str::to_lowercase).filter(|s| !s.is_empty())
        && host == fh
    {
        return true;
    }
    false
}

/// Reads a GitHub "latest release" JSON payload and returns a validated `ShSetUpdateInfo` if newer.
#[uniffi::export]
pub fn sh_set_updates_pick(
    current_version: String,
    feed_url: String,
    release_json: String,
) -> Option<ShSetUpdateInfo> {
    sh_set_updates_pick_asset(
        current_version,
        feed_url,
        release_json,
        DMG_ASSET_NAME.to_string(),
    )
}

/// Variant of `sh_set_updates_pick` selecting a specific DMG asset (e.g. `Vesper-arm64-client.dmg`
/// for viewer-only macOS builds) and its matching `<asset>.sha256` sidecar.
#[uniffi::export]
pub fn sh_set_updates_pick_asset(
    current_version: String,
    feed_url: String,
    release_json: String,
    dmg_asset_name: String,
) -> Option<ShSetUpdateInfo> {
    let val: Value = serde_json::from_str(&release_json).ok()?;
    let r = val.as_object()?;
    if r.get("draft").and_then(Value::as_bool) == Some(true)
        || r.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let tag = r.get("tag_name").and_then(Value::as_str).unwrap_or("");
    let version = parse_version_str(tag)?;
    if compare_versions_str(tag, &current_version) <= 0 {
        return None;
    }
    let page = r.get("html_url").and_then(Value::as_str).unwrap_or("");
    let (page_scheme, page_host) = parse_url_scheme_host(page)?;
    let (_, feed_host) = parse_url_scheme_host(&feed_url)?;
    if page_scheme != "https" || (page_host != "github.com" && page_host != feed_host) {
        return None;
    }
    let raw_name = r
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let name = if raw_name.is_empty() {
        tag.to_string()
    } else {
        raw_name.chars().take(100).collect()
    };

    let target_dmg = dmg_asset_name.trim();
    let target_dmg = if target_dmg.is_empty() {
        DMG_ASSET_NAME
    } else {
        target_dmg
    };
    let target_sha = format!("{target_dmg}.sha256");

    let mut dmg_url = None;
    let mut sha256_url = None;
    if let Some(assets) = r.get("assets").and_then(Value::as_array) {
        for asset in assets {
            let Some(obj) = asset.as_object() else {
                continue;
            };
            let (Some(asset_name), Some(dl)) = (
                obj.get("name").and_then(Value::as_str),
                obj.get("browser_download_url").and_then(Value::as_str),
            ) else {
                continue;
            };
            if !is_trusted_asset_url_str(dl, Some(&feed_host)) {
                continue;
            }
            if asset_name == target_dmg {
                dmg_url = Some(dl.to_string());
            } else if asset_name == target_sha {
                sha256_url = Some(dl.to_string());
            }
        }
    }

    let formatted_version = if version.pre.is_empty() {
        format!("{}.{}.{}", version.major, version.minor, version.patch)
    } else {
        format!(
            "{}.{}.{}-{}",
            version.major, version.minor, version.patch, version.pre
        )
    };
    Some(ShSetUpdateInfo {
        version: formatted_version,
        url: page.trim().to_string(),
        name,
        dmg_url,
        sha256_url,
    })
}

/// Parses a `shasum -a 256` checksum file (`<64-hex>  Vesper-arm64.dmg` or bare `<64-hex>`).
#[uniffi::export]
pub fn sh_set_updates_parse_sha256_checksum(
    content: String,
    expected_file_name: String,
) -> Option<String> {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut iter = line.splitn(2, char::is_whitespace);
        let hash_part = iter.next()?;
        let hash = hash_part.to_ascii_lowercase();
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        if let Some(rest) = iter.next() {
            let file = rest.trim().strip_prefix('*').unwrap_or(rest.trim());
            let base = file.rsplit('/').next().unwrap_or(file);
            if base != expected_file_name {
                continue;
            }
        }
        return Some(hash);
    }
    None
}

/// Extracts a 10-character Apple Developer TeamIdentifier from `codesign -dv --verbose=4` output.
#[uniffi::export]
pub fn sh_set_updates_parse_codesign_team_id(output: String) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[A-Z0-9]{10}$").unwrap());
    for raw_line in output.lines() {
        let line = raw_line.trim();
        let Some(rest) = line.strip_prefix("TeamIdentifier=") else {
            continue;
        };
        let value = rest.trim();
        if value.is_empty() || value.eq_ignore_ascii_case("not set") || !re.is_match(value) {
            return None;
        }
        return Some(value.to_string());
    }
    None
}

/// True when the app is Developer ID signed outside `/Volumes/` and `/AppTranslocation/` and
/// the update includes both DMG and SHA-256 URLs.
#[uniffi::export]
pub fn sh_set_updates_can_install_in_place(
    running_team_id: Option<String>,
    bundle_path: String,
    has_dmg_url: bool,
    has_sha256_url: bool,
) -> bool {
    if running_team_id.as_deref().is_none_or(str::is_empty) {
        return false;
    }
    if !bundle_path.ends_with(".app")
        || bundle_path.starts_with("/Volumes/")
        || bundle_path.contains("/AppTranslocation/")
    {
        return false;
    }
    has_dmg_url && has_sha256_url
}

/// Returns true when an update check is due (times in milliseconds since epoch).
#[uniffi::export]
pub fn sh_set_updates_is_check_due(
    last_checked_at: Option<f64>,
    now: f64,
    interval_ms: f64,
) -> bool {
    let Some(last) = last_checked_at else {
        return true;
    };
    if !last.is_finite() || last == 0.0 {
        return true;
    }
    now - last >= interval_ms || last > now
}

/// Builds the GitHub release asset download URL for a semver release.
#[uniffi::export]
pub fn sh_set_updates_release_asset_url(
    version: String,
    asset_name: String,
    repo: String,
) -> Option<String> {
    parse_version_str(&version)?;
    static ASSET_RE: OnceLock<Regex> = OnceLock::new();
    static REPO_RE: OnceLock<Regex> = OnceLock::new();
    let asset_re =
        ASSET_RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$").unwrap());
    let repo_re = REPO_RE.get_or_init(|| Regex::new(r"^[\w.-]+/[\w.-]+$").unwrap());
    if !asset_re.is_match(&asset_name) || !repo_re.is_match(&repo) {
        return None;
    }
    let tag = if version.starts_with('v') {
        version
    } else {
        format!("v{version}")
    };
    Some(format!(
        "https://github.com/{repo}/releases/download/{tag}/{asset_name}"
    ))
}

/// Builds the `User-Agent` header value for update feed checks.
#[uniffi::export]
pub fn sh_set_updates_user_agent(current_version: String) -> String {
    format!("Vesper-Mac/{current_version}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(
            parse_version_str("v1.2.3-beta.1"),
            Some(ShSetParsedVersion {
                major: 1,
                minor: 2,
                patch: 3,
                pre: "beta.1".into()
            })
        );
        assert!(parse_version_str("1.2").is_none());
        assert_eq!(compare_versions_str("0.2.0", "0.1.9"), 1);
        assert_eq!(compare_versions_str("1.0.0-rc.1", "1.0.0"), -1);
        assert_eq!(compare_versions_str("v1.10.0", "1.9.9"), 1);
    }

    #[test]
    fn pick_update_assets_checksum_and_install() {
        let feed = "https://api.github.com/repos/liamphmurphy/vesper/releases/latest";
        let rel = serde_json::json!({
            "tag_name": "v0.8.0",
            "html_url": "https://github.com/liamphmurphy/vesper/releases/tag/v0.8.0",
            "name": "Vesper 0.8.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "Vesper-arm64.dmg", "browser_download_url": "https://github.com/liamphmurphy/vesper/releases/download/v0.8.0/Vesper-arm64.dmg"},
                {"name": "Vesper-arm64.dmg.sha256", "browser_download_url": "https://objects.githubusercontent.com/releases/Vesper-arm64.dmg.sha256"},
                {"name": "Vesper-arm64-client.dmg", "browser_download_url": "https://github.com/liamphmurphy/vesper/releases/download/v0.8.0/Vesper-arm64-client.dmg"},
                {"name": "Vesper-arm64-client.dmg.sha256", "browser_download_url": "https://objects.githubusercontent.com/releases/Vesper-arm64-client.dmg.sha256"}
            ]
        });
        let picked = sh_set_updates_pick("0.7.4".into(), feed.into(), rel.to_string()).unwrap();
        assert_eq!(picked.version, "0.8.0");
        assert_eq!(
            picked.dmg_url.as_deref(),
            Some(
                "https://github.com/liamphmurphy/vesper/releases/download/v0.8.0/Vesper-arm64.dmg"
            )
        );
        assert!(picked.sha256_url.is_some());

        let picked_client = sh_set_updates_pick_asset(
            "0.7.4".into(),
            feed.into(),
            rel.to_string(),
            CLIENT_DMG_ASSET_NAME.into(),
        )
        .unwrap();
        assert_eq!(
            picked_client.dmg_url.as_deref(),
            Some(
                "https://github.com/liamphmurphy/vesper/releases/download/v0.8.0/Vesper-arm64-client.dmg"
            )
        );
        assert_eq!(
            picked_client.sha256_url.as_deref(),
            Some("https://objects.githubusercontent.com/releases/Vesper-arm64-client.dmg.sha256")
        );

        let hex = "a1b2c3d4".repeat(8);
        assert_eq!(
            sh_set_updates_parse_sha256_checksum(
                format!("{}  Vesper-arm64.dmg\n", hex.to_uppercase()),
                DMG_ASSET_NAME.into()
            ),
            Some(hex.clone())
        );
        assert_eq!(
            sh_set_updates_parse_sha256_checksum(
                format!("{hex} *dist/Vesper-arm64.dmg\n"),
                DMG_ASSET_NAME.into()
            ),
            Some(hex)
        );
        assert_eq!(
            sh_set_updates_parse_codesign_team_id("TeamIdentifier=ABCD123456\n".into()),
            Some("ABCD123456".into())
        );
        assert!(sh_set_updates_parse_codesign_team_id("TeamIdentifier=not set\n".into()).is_none());
        assert!(sh_set_updates_can_install_in_place(
            Some("ABCD123456".into()),
            "/Applications/Vesper.app".into(),
            true,
            true
        ));
        assert!(!sh_set_updates_can_install_in_place(
            Some("ABCD123456".into()),
            "/Volumes/Vesper/Vesper.app".into(),
            true,
            true
        ));
    }
}
